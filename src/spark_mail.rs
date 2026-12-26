use crate::{gmail_auth, outlook::Message};
use serde::Deserialize;
use std::{
    env,
    io::Read,
    os::windows::process::CommandExt,
    path::PathBuf,
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::SYSTEMTIME,
        System::{
            Registry::{HKEY_CURRENT_USER, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RegGetValueW},
            Threading::CREATE_NO_WINDOW,
            Variant::VariantTimeToSystemTime,
        },
    },
    core::w,
};

const OPEN_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_REPLY: u64 = 4 * 1024 * 1024;
const MAX_THREADS: usize = 6;

#[derive(Deserialize)]
struct SearchResult {
    emails: Vec<SparkMessage>,
}

#[derive(Deserialize)]
struct SparkMessage {
    id: u64,
    account: Option<String>,
    subject: Option<String>,
    #[serde(default)]
    is_comment: bool,
}

#[derive(Deserialize)]
struct ThreadResult {
    link: Option<String>,
}

pub fn find(
    message: &Message,
    account: &str,
    internet_id: &str,
    gmail_id: Option<&str>,
    saved: Option<&str>,
) -> Option<String> {
    let identity = Identity {
        account,
        internet_id: trimmed_message_id(internet_id),
        gmail_id: gmail_id.and_then(|id| u64::from_str_radix(id, 16).ok()),
    };
    if !valid_account(account) || (identity.internet_id.is_empty() && identity.gmail_id.is_none()) {
        return None;
    }
    let cli = cli_path()?;
    let deadline = Instant::now() + OPEN_TIMEOUT;
    find_with(message, &identity, saved, |args| run(&cli, args, deadline))
}

fn cli_path() -> Option<PathBuf> {
    [env::var_os("PATH"), current_user_path().map(Into::into)]
        .iter()
        .flatten()
        .flat_map(env::split_paths)
        .filter(|directory| directory.is_absolute())
        .map(|directory| directory.join("spark.exe"))
        .find(|path| path.is_file())
}

fn current_user_path() -> Option<String> {
    // Spark Setup can update the Windows user PATH after Indexer has started.
    let mut buffer = vec![0u16; 32768];
    let mut bytes = (buffer.len() * 2) as u32;
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Environment"),
            w!("Path"),
            RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
        .ok()
        .ok()?;
    }
    let end = buffer.iter().position(|&unit| unit == 0)?;
    String::from_utf16(&buffer[..end]).ok()
}

fn run(cli: &std::path::Path, args: &[&str], deadline: Instant) -> Option<Vec<u8>> {
    if Instant::now() >= deadline {
        return None;
    }
    let mut child = Command::new(cli)
        .args(args)
        .arg("--json")
        .creation_flags(CREATE_NO_WINDOW.0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let stdout = child.stdout.take()?;
    let (send, reply) = mpsc::sync_channel(1);
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let result = stdout
            .take(MAX_REPLY + 1)
            .read_to_end(&mut bytes)
            .ok()
            .filter(|&size| size as u64 <= MAX_REPLY)
            .map(|_| bytes);
        let _ = send.send(result);
    });
    let result = loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                break status
                    .success()
                    .then(|| {
                        reply
                            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                            .ok()
                            .flatten()
                    })
                    .flatten();
            }
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(12)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    result
}

fn find_with(
    message: &Message,
    identity: &Identity<'_>,
    saved: Option<&str>,
    mut run: impl FnMut(&[&str]) -> Option<Vec<u8>>,
) -> Option<String> {
    if let Some(saved) = saved.filter(|link| identity.matches(link))
        && let Some(link) = thread_link(&mut run, saved, identity)
    {
        return Some(link);
    }

    let filter = search_filter(message)?;
    let account = format!("--in={}", identity.account);
    let query = format!("--filter={filter}");
    let listing: SearchResult =
        serde_json::from_slice(&run(&["search", &account, &query, "--page-size=50"])?).ok()?;
    let subject = message.subject.trim();
    let mut candidates: Vec<_> = listing
        .emails
        .into_iter()
        .filter(|candidate| {
            candidate.id > 0
                && !candidate.is_comment
                && candidate
                    .account
                    .as_deref()
                    .is_none_or(|account| identity.account.eq_ignore_ascii_case(account.trim()))
        })
        .collect();
    // Subject only prioritizes candidates. The link's mailbox and message ID determine the match.
    candidates
        .sort_by_key(|candidate| candidate.subject.as_deref().unwrap_or("").trim() != subject);
    let mut tried = Vec::new();
    for candidate in candidates {
        if tried.contains(&candidate.id) {
            continue;
        }
        if tried.len() == MAX_THREADS {
            break;
        }
        tried.push(candidate.id);
        if let Some(link) = thread_link(&mut run, &candidate.id.to_string(), identity) {
            return Some(link);
        }
    }
    None
}

fn thread_link(
    run: &mut impl FnMut(&[&str]) -> Option<Vec<u8>>,
    target: &str,
    identity: &Identity<'_>,
) -> Option<String> {
    let thread: ThreadResult = serde_json::from_slice(&run(&["thread", target])?).ok()?;
    let href = thread.link?;
    let token = spark_token(&href)?;
    identity
        .matches_token(token)
        .then(|| format!("readdle-spark://bl={token}"))
}

fn search_filter(message: &Message) -> Option<String> {
    let date = |days| {
        let mut value = SYSTEMTIME::default();
        (unsafe { VariantTimeToSystemTime(message.received_at.floor() + days, &mut value) } != 0)
            .then(|| format!("{:04}/{:02}/{:02}", value.wYear, value.wMonth, value.wDay))
    };
    let mut filter = format!("after:{} before:{}", date(-2.0)?, date(2.0)?);
    let subject: String = message
        .subject
        .chars()
        .map(|character| {
            if character.is_control() || matches!(character, '"' | '\\') {
                ' '
            } else {
                character
            }
        })
        .take(160)
        .collect();
    let subject = subject.trim();
    if !subject.is_empty() {
        use std::fmt::Write as _;
        let _ = write!(filter, " subject:\"{subject}\"");
    }
    Some(filter)
}

pub fn valid_account(value: &str) -> bool {
    value.len() <= 254
        && value
            .split_once('@')
            .is_some_and(|(local, domain)| !local.is_empty() && !domain.is_empty())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b".+_-%@".contains(&byte))
        && value.bytes().filter(|&byte| byte == b'@').count() == 1
}

fn spark_token(link: &str) -> Option<&str> {
    let token = if let Some(query) = link.strip_prefix("https://sparkmailapp.com/dpl/bl?") {
        query
            .split('&')
            .find_map(|parameter| parameter.strip_prefix("token="))?
    } else {
        link.strip_prefix("readdle-spark://bl=")
            .or_else(|| link.strip_prefix("readdlespark://bl="))?
    };
    (!token.is_empty()
        && token.len() < 8192
        && token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"%+/_-=".contains(&byte)))
    .then_some(token)
}

pub fn trimmed_message_id(id: &str) -> &str {
    let id = id.trim();
    id.strip_prefix('<')
        .and_then(|id| id.strip_suffix('>'))
        .unwrap_or(id)
}

struct Identity<'a> {
    account: &'a str,
    internet_id: &'a str,
    gmail_id: Option<u64>,
}

impl Identity<'_> {
    fn matches(&self, url: &str) -> bool {
        spark_token(url).is_some_and(|token| self.matches_token(token))
    }

    fn matches_token(&self, token: &str) -> bool {
        let Some(decoded) = crate::http::unescape_bytes(&token.replace('+', "%2B")) else {
            return false;
        };
        let encoded: Vec<_> = decoded
            .into_iter()
            .filter(|byte| !matches!(byte, b'\r' | b'\n'))
            .collect();
        let Some(decoded) = std::str::from_utf8(&encoded)
            .ok()
            .and_then(gmail_auth::decode_base64)
            .and_then(|bytes| String::from_utf8(bytes).ok())
        else {
            return false;
        };
        let field = |key| {
            decoded
                .split(';')
                .filter_map(|part| part.split_once(':'))
                .find_map(|(name, value)| (name == key).then_some(value))
        };
        if !field("A").is_some_and(|account| self.account.eq_ignore_ascii_case(account.trim())) {
            return false;
        }
        let gmail_id = field("gID").filter(|value| !value.is_empty() && *value != "0");
        if let (Some(expected), Some(actual)) = (self.gmail_id, gmail_id) {
            // Gmail's native ID identifies the message even if older local records lack the header.
            return actual.parse::<u64>().ok() == Some(expected);
        }
        !self.internet_id.is_empty()
            && field("ID").is_some_and(|id| trimmed_message_id(id) == self.internet_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const GOOD: &str =
        "QTp1c2VyQGV4YW1wbGUub3JnO0lEOm1haWxAZXhhbXBsZS5vcmc7Z0lEOjI1NTsxNzY1MDAwMDAw";
    const WRONG_ID: &str =
        "QTp1c2VyQGV4YW1wbGUub3JnO0lEOm90aGVyQGV4YW1wbGUub3JnO2dJRDo5OzE3NjUwMDAwMDA=";
    const WRONG_ACCOUNT: &str =
        "QTpvdGhlckBleGFtcGxlLm9yZztJRDptYWlsQGV4YW1wbGUub3JnO2dJRDo5OzE3NjUwMDAwMDA=";

    #[test]
    fn exact_message_wins_over_same_subject_and_name() {
        let message = Message::from_index(
            "ff".into(),
            "Repeated subject".into(),
            "Same sender".into(),
            46000.0,
            "user@example.org".into(),
            "gmail:user@example.org".into(),
        );
        let target = Identity {
            account: "user@example.org",
            internet_id: "mail@example.org",
            gmail_id: Some(255),
        };
        let mut invoked = Vec::new();
        let resolver = |args: &[&str]| {
            invoked.push(args[0].to_owned());
            let response = match args {
                ["search", ..] => json!({"emails":[
                    {"id": 8, "account":"user@example.org", "subject":"Repeated subject"},
                    {"id": 9, "account":"user@example.org", "subject":"Repeated subject"}
                ]}),
                ["thread", "8"] => json!({"link":format!("readdle-spark://bl={WRONG_ID}")}),
                ["thread", "9"] => {
                    json!({"link":format!("https://sparkmailapp.com/dpl/bl?token={GOOD}")})
                }
                _ => panic!("unexpected Spark command"),
            };
            serde_json::to_vec(&response).ok()
        };
        assert_eq!(
            find_with(&message, &target, None, resolver),
            Some(format!("readdle-spark://bl={GOOD}"))
        );
        assert_eq!(invoked, ["search", "thread", "thread"]);
    }

    #[test]
    fn rejects_other_accounts_wrong_ids_and_non_spark_links() {
        let target = Identity {
            account: "user@example.org",
            internet_id: "mail@example.org",
            gmail_id: None,
        };
        assert!(target.matches(&format!("readdle-spark://bl={GOOD}")));
        for url in [
            format!("readdle-spark://bl={WRONG_ID}"),
            format!("readdle-spark://bl={WRONG_ACCOUNT}"),
            format!("https://example.org/dpl/bl?token={GOOD}"),
            "readdle-spark://bl=unknownFormat".into(),
        ] {
            assert!(!target.matches(&url));
        }
    }

    #[test]
    fn inconclusive_spark_lookup_returns_no_link() {
        let message = Message::from_index(
            "ff".into(),
            "Repeated subject".into(),
            String::new(),
            46000.0,
            "user@example.org".into(),
            "gmail:user@example.org".into(),
        );
        let target = Identity {
            account: "user@example.org",
            internet_id: "mail@example.org",
            gmail_id: Some(255),
        };
        assert_eq!(find_with(&message, &target, None, |_| None), None);
        let reply = |args: &[&str]| {
            let response = if args[0] == "search" {
                json!({"emails":[{"id": 8, "subject": "Repeated subject"}]})
            } else {
                json!({"link":format!("readdle-spark://bl={WRONG_ID}")})
            };
            serde_json::to_vec(&response).ok()
        };
        assert_eq!(find_with(&message, &target, None, reply), None);
    }
}
