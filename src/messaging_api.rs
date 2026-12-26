use super::sync_store::{Batch, PageError, Sync, Window};
use super::{Account, IndexedMessage, Registration, Result, Source, now};
use crate::{
    gmail_auth,
    http::{Connection, escape, form, unescape_bytes},
    microsoft_mail,
};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};
use windows::core::w;

const SLACK_SCOPES: &str = "channels:read,channels:history,groups:read,groups:history,im:read,im:history,mpim:read,mpim:history,users:read";
const TEAMS_SCOPES: &str = "User.Read Chat.Read Team.ReadBasic.All Channel.ReadBasic.All ChannelMessage.Read.All offline_access";
fn teams_directory(tenant: Option<&str>) -> &str {
    tenant
        .filter(|tenant| microsoft_mail::valid_client_id(tenant))
        .unwrap_or("organizations")
}

fn required<'a>(value: &'a Value, key: &str) -> Result<&'a str> {
    value[key]
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| format!("The messaging provider omitted {key}."))
}

fn request_token(source: Source, tenant: Option<&str>, fields: &[(&str, &str)]) -> Result<Value> {
    let path;
    let (host, endpoint) = match source {
        Source::Slack => (w!("slack.com"), "/api/oauth.v2.access"),
        Source::Teams => {
            path = format!("/{}/oauth2/v2.0/token", teams_directory(tenant));
            (w!("login.microsoftonline.com"), path.as_str())
        }
    };
    let value = Connection::new(host)
        .and_then(|http| http.request(endpoint, None, Some(&form(fields))))
        .map_err(|error| {
            format!(
                "{} authorization failed (HTTP {}). Check the registration and permissions.",
                source.label(),
                error.0
            )
        })?;
    if source == Source::Slack && value["ok"].as_bool() != Some(true) {
        return Err(format!(
            "Slack authorization failed: {}.",
            value["error"].as_str().unwrap_or("unknown error")
        ));
    }
    Ok(value)
}

fn apply_tokens(source: Source, account: &mut Account, response: &Value) -> Result<()> {
    let tokens = response.get("authed_user").unwrap_or(response);
    if source == Source::Slack
        && tokens["token_type"]
            .as_str()
            .is_some_and(|kind| kind != "user")
    {
        return Err("Slack returned an app token. Authorize the requested user scopes.".into());
    }
    let access = required(tokens, "access_token")?;
    if !access.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err("The provider returned an invalid access token.".into());
    }
    account.access = access.into();
    if let Some(refresh) = tokens["refresh_token"].as_str() {
        account.refresh = Some(refresh.into());
    }
    account.expires = tokens["expires_in"]
        .as_u64()
        .map_or(u64::MAX, |seconds| now().saturating_add(seconds));
    Ok(())
}

pub(super) fn authorize(
    source: Source,
    owner: isize,
    registration: Registration,
) -> Result<Account> {
    let client = registration.client.as_str();
    let teams_endpoint;
    let (endpoint, scope, options, port): (_, _, &[(&str, &str)], _) = match source {
        Source::Slack => {
            if !super::valid_slack_client_id(client) {
                return Err(Source::Slack.registration_required().into());
            }
            (
                "https://slack.com/oauth/v2/authorize",
                "",
                &[("user_scope", SLACK_SCOPES)],
                48271,
            )
        }
        Source::Teams => {
            if !microsoft_mail::valid_client_id(client) {
                return Err("Teams sign-in needs an approved app registration.".into());
            }
            let directory = teams_directory(registration.tenant.as_deref());
            teams_endpoint =
                format!("https://login.microsoftonline.com/{directory}/oauth2/v2.0/authorize");
            (
                teams_endpoint.as_str(),
                TEAMS_SCOPES,
                &[("prompt", "select_account"), ("response_mode", "query")],
                0,
            )
        }
    };
    let [code, redirect, verifier] = gmail_auth::browser_authorize_at(
        owner,
        endpoint,
        "localhost",
        client,
        scope,
        options,
        port,
    )?;
    let mut fields = vec![
        ("client_id", client),
        ("redirect_uri", &redirect),
        ("code", &code),
        ("code_verifier", &verifier),
        ("grant_type", "authorization_code"),
    ];
    if source == Source::Teams {
        fields.push(("scope", TEAMS_SCOPES));
    }
    let response = request_token(source, registration.tenant.as_deref(), &fields)?;
    let mut account = Account {
        identity: String::new(),
        label: String::new(),
        client: registration.client,
        tenant: registration.tenant,
        access: String::new(),
        refresh: None,
        expires: 0,
        workspace_url: None,
    };
    apply_tokens(source, &mut account, &response)?;
    let stay = || false;
    let access = || Ok(account.access.clone());
    let api = Client::new(source, &access, &stay)?;
    match source {
        Source::Slack => {
            let profile = api
                .get("/api/auth.test")?
                .ok_or("Slack could not verify the account.")?;
            account.identity = format!(
                "{}:{}",
                required(&profile, "team_id")?,
                required(&profile, "user_id")?
            );
            account.label = format!(
                "{} · {}",
                required(&profile, "team")?,
                required(&profile, "user")?
            );
            account.workspace_url = profile["url"].as_str().and_then(slack_workspace);
        }
        Source::Teams => {
            let granted = required(&response, "scope")?;
            for permission in [
                "Chat.Read",
                "Team.ReadBasic.All",
                "Channel.ReadBasic.All",
                "ChannelMessage.Read.All",
            ] {
                if !granted.split_whitespace().any(|scope| {
                    scope
                        .rsplit('/')
                        .next()
                        .is_some_and(|value| value.eq_ignore_ascii_case(permission))
                }) {
                    return Err(format!(
                        "Teams did not grant {permission}. Ask your Microsoft Entra administrator to approve the app."
                    ));
                }
            }
            let profile = api
                .get("/v1.0/me?$select=id,userPrincipalName")?
                .ok_or("Teams could not verify the account.")?;
            account.identity = required(&profile, "id")?.into();
            account.label = required(&profile, "userPrincipalName")?.into();
        }
    }
    Ok(account)
}

pub(super) fn refresh_access(source: Source, account: &mut Account) -> Result<()> {
    if account.expires > now().saturating_add(300) {
        return Ok(());
    }
    let refresh = account
        .refresh
        .as_deref()
        .ok_or("Reconnect the account to continue indexing.")?;
    let mut fields = vec![
        ("grant_type", "refresh_token"),
        ("client_id", account.client.as_str()),
        ("refresh_token", refresh),
    ];
    if source == Source::Teams {
        fields.push(("scope", TEAMS_SCOPES));
    }
    let response = request_token(source, account.tenant.as_deref(), &fields)?;
    apply_tokens(source, account, &response)?;
    account.save(source)
}

struct Client<'a> {
    source: Source,
    connection: Connection,
    access: &'a dyn Fn() -> Result<String>,
    cancelled: &'a dyn Fn() -> bool,
}

impl<'a> Client<'a> {
    fn new(
        source: Source,
        access: &'a dyn Fn() -> Result<String>,
        cancelled: &'a dyn Fn() -> bool,
    ) -> Result<Self> {
        let host = match source {
            Source::Slack => w!("slack.com"),
            Source::Teams => w!("graph.microsoft.com"),
        };
        let connection = Connection::new(host).map_err(|error| error.to_string())?;
        Ok(Self {
            source,
            connection,
            access,
            cancelled,
        })
    }

    fn get(&self, path: &str) -> std::result::Result<Option<Value>, PageError> {
        let prefix = match self.source {
            Source::Slack => "/api/",
            Source::Teams => "/v1.0/",
        };
        if !path.starts_with(prefix) || path.chars().any(char::is_control) {
            return Err("Invalid messaging API page.".into());
        }
        for attempt in 0..=4 {
            if (self.cancelled)() {
                return Err("Indexing stopped.".into());
            }
            let token = (self.access)()?;
            if token.is_empty() || !token.bytes().all(|byte| byte.is_ascii_graphic()) {
                return Err("Reconnect the account to continue indexing.".into());
            }
            match self.connection.request(path, Some(&token), None) {
                Ok(page) if self.source == Source::Slack && page["ok"].as_bool() != Some(true) => {
                    let code = page["error"].as_str().unwrap_or("invalid response");
                    return match code {
                        "not_in_channel" | "channel_not_found" | "thread_not_found"
                        | "access_denied" | "no_permission" => Ok(None),
                        "invalid_cursor" => Err(PageError::ExpiredCursor),
                        _ => Err(format!("Slack sync failed: {code}.").into()),
                    };
                }
                Ok(page) => return Ok(Some(page)),
                Err(error) if matches!(error.0, 403 | 404) => return Ok(None),
                Err(error)
                    if self.source == Source::Teams
                        && (error.0 == 410 || (error.0 == 400 && graph_has_skip_token(path))) =>
                {
                    return Err(PageError::ExpiredCursor);
                }
                Err(error) if error.0 == 429 && attempt < 4 => {
                    for _ in 0..error.2.unwrap_or(60).max(1).saturating_mul(4) {
                        if (self.cancelled)() {
                            return Err("Indexing stopped.".into());
                        }
                        std::thread::sleep(Duration::from_millis(250));
                    }
                }
                Err(error) => {
                    return Err(
                        format!("{} sync failed (HTTP {}).", self.source.label(), error.0).into(),
                    );
                }
            }
        }
        unreachable!()
    }

    fn page(&self, path: &str, key: &str) -> std::result::Result<Option<Page>, PageError> {
        let Some(mut page) = self.get(path)? else {
            return Ok(None);
        };
        let Value::Array(entries) = page[key].take() else {
            return Err("The provider returned an invalid page.".into());
        };
        let next = match self.source {
            Source::Slack => {
                let cursor = page["response_metadata"]["next_cursor"]
                    .as_str()
                    .unwrap_or("")
                    .trim();
                let more = page["has_more"].as_bool() == Some(true);
                if key == "messages"
                    && (more || !cursor.is_empty())
                    && let Some(last) = entries.last()
                {
                    let bound = if path.starts_with("/api/conversations.replies?") {
                        "oldest"
                    } else {
                        "latest"
                    };
                    Some(slack_boundary(path, bound, required(last, "ts")?))
                } else if !cursor.is_empty() {
                    let clean = path.split("&cursor=").next().unwrap_or(path);
                    Some(format!("{clean}&cursor={}", escape(cursor)))
                } else if more {
                    return Err("Slack omitted its pagination cursor.".into());
                } else {
                    None
                }
            }
            Source::Teams => page["@odata.nextLink"]
                .as_str()
                .map(graph_page)
                .transpose()?
                .map(str::to_owned),
        };
        if next.as_deref() == Some(path) {
            return Err("The provider returned the same page twice.".into());
        }
        Ok(Some(Page { entries, next }))
    }

    fn pages(
        &self,
        base: &str,
        key: &str,
        mut consume: impl FnMut(&Value) -> Result<()>,
    ) -> Result<bool> {
        let mut path = base.to_owned();
        loop {
            let Some(page) = self.page(&path, key)? else {
                return Ok(false);
            };
            for entry in &page.entries {
                consume(entry)?;
            }
            let Some(next) = page.next else {
                return Ok(true);
            };
            path = next;
        }
    }
}

struct Page {
    entries: Vec<Value>,
    next: Option<String>,
}

fn graph_has_skip_token(path: &str) -> bool {
    path.split_once('?').is_some_and(|(_, query)| {
        query
            .split('&')
            .filter_map(|part| part.split_once('='))
            .any(|(key, _)| {
                key.eq_ignore_ascii_case("$skiptoken") || key.eq_ignore_ascii_case("%24skiptoken")
            })
    })
}

fn slack_boundary(path: &str, bound: &str, stamp: &str) -> String {
    let (endpoint, query) = path.split_once('?').unwrap_or((path, ""));
    let keep = query.split('&').filter(|part| {
        let key = part.split_once('=').map(|(key, _)| key);
        !part.is_empty() && key != Some(bound) && key != Some("cursor")
    });
    let update = format!("{bound}={}", escape(stamp));
    let query = keep
        .chain(std::iter::once(update.as_str()))
        .collect::<Vec<_>>()
        .join("&");
    format!("{endpoint}?{query}")
}

fn slack_window(base: &str, window: Window) -> String {
    format!("{base}&oldest={}&latest={}", window.since, window.until)
}

fn graph_page(link: &str) -> Result<&str> {
    link.strip_prefix("https://graph.microsoft.com")
        .filter(|path| path.starts_with("/v1.0/"))
        .ok_or_else(|| "Teams returned an invalid page.".into())
}

fn slack_workspace(value: &str) -> Option<String> {
    let host = value.strip_prefix("https://")?.trim_end_matches('/');
    let workspace = host.strip_suffix(".slack.com")?;
    (!workspace.is_empty()
        && workspace
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-'))
    .then(|| format!("https://{host}"))
}

fn display(value: &Value, key: &str) -> Option<String> {
    value[key]
        .as_str()
        .filter(|value| !value.trim().is_empty())
        .map(str::to_owned)
}

fn slack_scan(api: &Client<'_>, workspace: &str, sync: &Sync<'_>) -> Result<usize> {
    let mut names = HashMap::new();
    api.pages("/api/users.list?limit=200", "members", |user| {
        if let Some(name) =
            display(&user["profile"], "display_name").or_else(|| display(user, "real_name"))
        {
            names.insert(required(user, "id")?.to_owned(), name);
        }
        Ok(())
    })?;
    let mut restricted = 0;
    let conversations = api.pages(
        "/api/conversations.list?types=public_channel,private_channel,im,mpim&exclude_archived=false&limit=200",
        "channels",
        |channel| {
            let id = required(channel, "id")?;
            let location = if channel["is_im"].as_bool() == Some(true) {
                channel["user"].as_str().and_then(|id| names.get(id)).cloned().unwrap_or_else(|| "Direct message".into())
            } else {
                display(channel, "name").unwrap_or_else(|| "Group conversation".into())
            };
            let base = format!("/api/conversations.history?channel={}&limit=100", escape(id));
            let readable = sync.stream(&format!("slack/{id}"), api.cancelled, |cursor, window| {
                let path = cursor.map(str::to_owned).unwrap_or_else(|| slack_window(&base, window));
                let Some(page) = api.page(&path, "messages")? else { return Ok(None); };
                let mut batch = Batch::default();
                batch.next = page.next;
                for message in &page.entries {
                    slack_change(workspace, &names, id, &location, message, &mut batch)?;
                    if message["reply_count"].as_u64().unwrap_or(0) > 0 {
                        batch.threads.push((id.into(), required(message, "ts")?.into()));
                    }
                }
                Ok(Some(batch))
            })?;
            let mut complete = readable;
            if readable {
                for root in sync.slack_threads(id)? {
                    let base = format!("/api/conversations.replies?channel={}&ts={}&limit=100", escape(id), escape(&root));
                    let found = sync.stream(&format!("slack/{id}/{root}"), api.cancelled, |cursor, window| {
                        let path = cursor.map(str::to_owned).unwrap_or_else(|| slack_window(&base, window));
                        let Some(page) = api.page(&path, "messages")? else { return Ok(None); };
                        let mut batch = Batch::default();
                        batch.next = page.next;
                        for reply in &page.entries {
                            if reply["ts"].as_str() != Some(&root) {
                                slack_change(workspace, &names, id, &location, reply, &mut batch)?;
                            }
                        }
                        Ok(Some(batch))
                    })?;
                    complete &= found;
                }
            }
            if complete { sync.reconcile(id)?; }
            restricted += usize::from(!complete);
            Ok(())
        },
    )?;
    if !conversations {
        return Err("Slack could not enumerate conversations. Check account authorization.".into());
    }
    Ok(restricted)
}

fn slack_change(
    workspace: &str,
    names: &HashMap<String, String>,
    id: &str,
    location: &str,
    value: &Value,
    batch: &mut Batch,
) -> Result<()> {
    if matches!(
        value["subtype"].as_str(),
        Some("message_deleted" | "tombstone")
    ) {
        if let Some(stamp) = value["deleted_ts"]
            .as_str()
            .or_else(|| value["ts"].as_str())
        {
            batch.remove(id, stamp);
        }
        return Ok(());
    }
    slack_message(workspace, names, id, location, value, &mut |message| {
        batch.add(message);
        Ok(())
    })
}

fn slack_message(
    workspace: &str,
    names: &HashMap<String, String>,
    conversation: &str,
    location: &str,
    message: &Value,
    add: &mut impl FnMut(IndexedMessage<'_>) -> Result<()>,
) -> Result<()> {
    let Some(text) = message["text"]
        .as_str()
        .filter(|text| !text.trim().is_empty())
    else {
        return Ok(());
    };
    if matches!(
        message["subtype"].as_str(),
        Some("message_deleted" | "tombstone")
    ) {
        return Ok(());
    }
    let id = required(message, "ts")?;
    let sent = id
        .split('.')
        .next()
        .and_then(|value| value.parse::<u64>().ok())
        .ok_or("Slack returned an invalid timestamp.")?;
    let sender = message["user"]
        .as_str()
        .and_then(|id| names.get(id))
        .map(String::as_str)
        .or_else(|| message["username"].as_str())
        .or_else(|| message["user"].as_str())
        .unwrap_or("Slack");

    let link = format!(
        "{workspace}/archives/{}/p{}",
        escape(conversation),
        escape(&id.replace('.', ""))
    );
    let text = text
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&");
    add(IndexedMessage {
        conversation,
        id,
        text: &text,
        sender,
        location,
        sent,
        link: &link,
    })
}

fn teams_scan(api: &Client<'_>, sync: &Sync<'_>) -> Result<usize> {
    let mut restricted = 0;
    if !api.pages("/v1.0/me/chats?$top=50&$expand=members", "value", |chat| {
        let id = required(chat, "id")?;
        let location = display(chat, "topic").unwrap_or_else(|| {
            let names: Vec<_> = chat["members"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|member| member["displayName"].as_str())
                .collect();
            if names.is_empty() {
                "Teams chat".into()
            } else {
                names.join(", ")
            }
        });
        let base = format!(
            "/v1.0/chats/{}/messages?$top=50&$orderby=lastModifiedDateTime%20desc",
            escape(id)
        );
        let readable = sync.stream(
            &format!("teams/chat/{id}"),
            api.cancelled,
            |cursor, window| {
                let path = match cursor {
                    Some(cursor) => cursor.to_owned(),
                    None if window.since > 0 => {
                        let filter = format!(
                            "lastModifiedDateTime gt {} and lastModifiedDateTime lt {}",
                            graph_timestamp(window.since)?,
                            graph_timestamp(window.until)?
                        );
                        format!("{base}&$filter={}", escape(&filter))
                    }
                    None => base.clone(),
                };
                let Some(page) = api.page(&path, "value")? else {
                    return Ok(None);
                };
                let mut batch = Batch::default();
                batch.next = page.next;
                for message in &page.entries {
                    teams_change(id, &location, message, None, &mut batch)?;
                }
                Ok(Some(batch))
            },
        )?;
        if readable {
            sync.reconcile(id)?;
        }
        restricted += usize::from(!readable);
        Ok(())
    })? {
        return Err("Teams could not enumerate chats. Check the Chat.Read permission.".into());
    }

    let mut channels = HashSet::new();
    if !api.pages("/v1.0/me/teamwork/associatedTeams", "value", |team| {
        let team_id = required(team, "id")?;
        let team_name = team["displayName"].as_str().unwrap_or("Teams");
        let path = format!("/v1.0/teams/{}/allChannels", escape(team_id));
        if !api.pages(&path, "value", |channel| {
            let id = required(channel, "id")?;
            let host = channel["webUrl"]
                .as_str()
                .and_then(|url| url.split_once('?'))
                .and_then(|(_, query)| {
                    query
                        .split('&')
                        .find_map(|part| part.strip_prefix("groupId="))
                })
                .and_then(unescape_bytes)
                .and_then(|id| String::from_utf8(id).ok())
                .filter(|id| microsoft_mail::valid_client_id(id))
                .unwrap_or_else(|| team_id.to_owned());
            if !channels.insert((host.clone(), id.to_owned())) {
                return Ok(());
            }
            let location = format!(
                "{team_name} / {}",
                channel["displayName"].as_str().unwrap_or("Channel")
            );
            let base = format!(
                "/v1.0/teams/{}/channels/{}/messages",
                escape(&host),
                escape(id)
            );
            let feed = format!("teams/channel/{host}/{id}");
            let readable = sync.stream(&feed, api.cancelled, |cursor, window| {
                let path = cursor
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("{base}?$top=20&$expand=replies"));
                let Some(page) = api.page(&path, "value")? else {
                    return Ok(None);
                };
                let mut batch = Batch::default();
                batch.next = page.next;
                for message in &page.entries {
                    // Graph orders whole reply chains by their most recent modification.
                    // A chain with missing or paged replies cannot prove the cutoff.
                    if window.since > 0
                        && teams_chain_modified(message)
                            .is_some_and(|modified| modified < window.since)
                    {
                        batch.next = None;
                        break;
                    }
                    teams_change(id, &location, message, Some(&host), &mut batch)?;
                    let root = required(message, "id")?;
                    let next = if let Some(replies) = message["replies"].as_array() {
                        for reply in replies {
                            teams_change(id, &location, reply, Some(&host), &mut batch)?;
                        }
                        message["replies@odata.nextLink"]
                            .as_str()
                            .map(graph_page)
                            .transpose()?
                            .map(str::to_owned)
                    } else {
                        Some(format!("{base}/{}/replies?$top=50", escape(root)))
                    };
                    if let Some(next) = next {
                        let complete =
                            sync.stream(&format!("{feed}/{root}"), api.cancelled, |cursor, _| {
                                let Some(replies) = api.page(cursor.unwrap_or(&next), "value")?
                                else {
                                    return Ok(None);
                                };
                                let mut replies_batch = Batch::default();
                                replies_batch.next = replies.next;
                                for reply in &replies.entries {
                                    teams_change(
                                        id,
                                        &location,
                                        reply,
                                        Some(&host),
                                        &mut replies_batch,
                                    )?;
                                }
                                Ok(Some(replies_batch))
                            })?;
                        batch.incomplete |= !complete;
                    }
                }
                Ok(Some(batch))
            })?;
            if readable {
                sync.reconcile(id)?;
            }
            restricted += usize::from(!readable);
            Ok(())
        })? {
            restricted += 1;
        }
        Ok(())
    })? {
        return Err(
            "Teams could not enumerate channels. Check the Teams and channel permissions.".into(),
        );
    }
    Ok(restricted)
}

fn teams_chain_modified(message: &Value) -> Option<u64> {
    if message["replies@odata.nextLink"].is_string() {
        return None;
    }
    let replies = message["replies"].as_array()?;
    std::iter::once(message)
        .chain(replies)
        .try_fold(0, |latest, entry| {
            let stamp = microsoft_mail::utc_millis(entry["lastModifiedDateTime"].as_str()?)? / 1000;
            Some(latest.max(stamp))
        })
}

fn graph_timestamp(seconds: u64) -> Result<String> {
    use windows::Win32::{
        Foundation::{FILETIME, SYSTEMTIME},
        System::Time::FileTimeToSystemTime,
    };
    let ticks = seconds
        .checked_add(11_644_473_600)
        .and_then(|seconds| seconds.checked_mul(10_000_000))
        .ok_or("Invalid Teams sync timestamp.")?;
    let time = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let mut utc = SYSTEMTIME::default();
    unsafe {
        FileTimeToSystemTime(&time, &mut utc).map_err(|error| error.to_string())?;
    }
    Ok(format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        utc.wYear, utc.wMonth, utc.wDay, utc.wHour, utc.wMinute, utc.wSecond
    ))
}

fn teams_change(
    conversation: &str,
    location: &str,
    message: &Value,
    team: Option<&str>,
    batch: &mut Batch,
) -> Result<()> {
    if message["deletedDateTime"].is_string() {
        batch.remove(conversation, required(message, "id")?);
        return Ok(());
    }
    teams_message(conversation, location, message, team, &mut |message| {
        batch.add(message);
        Ok(())
    })
}

fn teams_message(
    conversation: &str,
    location: &str,
    message: &Value,
    team: Option<&str>,
    add: &mut impl FnMut(IndexedMessage<'_>) -> Result<()>,
) -> Result<()> {
    if message["deletedDateTime"].is_string()
        || message["messageType"].as_str() == Some("systemEventMessage")
    {
        return Ok(());
    }
    let body = &message["body"];
    let Some(text) = body["content"]
        .as_str()
        .filter(|text| !text.trim().is_empty())
    else {
        return Ok(());
    };
    let plain;
    let text = if body["contentType"]
        .as_str()
        .is_some_and(|kind| kind.eq_ignore_ascii_case("html"))
    {
        plain = crate::gmail::html_to_text(text);
        &plain
    } else {
        text
    };
    if text.trim().is_empty() {
        return Ok(());
    }
    let id = required(message, "id")?;
    let sent = microsoft_mail::utc_millis(required(message, "createdDateTime")?)
        .ok_or("Teams returned an invalid timestamp.")?
        / 1000;
    let sender = message["from"]["user"]["displayName"]
        .as_str()
        .or_else(|| message["from"]["application"]["displayName"].as_str())
        .unwrap_or("Teams");
    let fallback;
    let link = if let Some(link) = message["webUrl"]
        .as_str()
        .filter(|url| valid_link(Source::Teams, url))
    {
        link
    } else {
        fallback = format!(
            "https://teams.microsoft.com/l/message/{}/{}{}",
            escape(conversation),
            escape(id),
            team.map(|team| format!("?groupId={}", escape(team)))
                .unwrap_or_default()
        );
        &fallback
    };
    add(IndexedMessage {
        conversation,
        id,
        text,
        sender,
        location,
        sent,
        link,
    })
}

pub(super) fn scan(
    source: Source,
    account: &mut Account,
    cancelled: &impl Fn() -> bool,
    sync: &Sync<'_>,
) -> Result<usize> {
    let workspace = account
        .workspace_url
        .clone()
        .unwrap_or_else(|| "https://app.slack.com".into());
    let account = std::cell::RefCell::new(account);
    let access = || {
        let mut account = account.borrow_mut();
        refresh_access(source, &mut account)?;
        Ok(account.access.clone())
    };
    let api = Client::new(source, &access, cancelled)?;
    match source {
        Source::Slack => slack_scan(&api, &workspace, sync),
        Source::Teams => teams_scan(&api, sync),
    }
}

pub(super) fn valid_link(source: Source, link: &str) -> bool {
    let Some((host, path)) = link
        .strip_prefix("https://")
        .and_then(|url| url.split_once('/'))
    else {
        return false;
    };
    if link
        .chars()
        .any(|ch| ch.is_control() || matches!(ch, '\\' | '"'))
    {
        return false;
    }
    match source {
        Source::Slack => {
            slack_workspace(&format!("https://{host}")).is_some() && path.starts_with("archives/")
        }
        Source::Teams => {
            matches!(host, "teams.microsoft.com" | "teams.cloud.microsoft")
                && path.starts_with("l/message/")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn teams_authority_supports_an_approved_single_tenant_or_organizations() {
        let tenant = "00112233-4455-6677-8899-aabbccddeeff";
        assert_eq!(teams_directory(Some(tenant)), tenant);
        assert_eq!(teams_directory(None), "organizations");
        assert_eq!(teams_directory(Some("../common")), "organizations");
    }

    #[test]
    fn teams_message_fixture_keeps_local_text_and_skips_deleted_messages() {
        let mut fixture = serde_json::json!({
            "id": "456", "createdDateTime": "2026-03-04T10:01:00Z",
            "messageType": "message",
            "body": {"contentType": "html", "content": "<p>Réunion &amp; catalogue</p>"},
            "from": {"user": {"displayName": "Laura"}}
        });
        let mut results = Vec::new();
        let mut capture = |message: IndexedMessage<'_>| {
            results.push((
                message.text.trim().to_owned(),
                message.sender.to_owned(),
                message.link.to_owned(),
            ));
            Ok(())
        };
        teams_message("19:test", "General", &fixture, None, &mut capture).unwrap();
        fixture["deletedDateTime"] = serde_json::json!("2026-03-04T10:02:00Z");
        teams_message("19:test", "General", &fixture, None, &mut capture).unwrap();
        assert_eq!(
            results,
            [(
                "Réunion & catalogue".into(),
                "Laura".into(),
                "https://teams.microsoft.com/l/message/19%3Atest/456".into()
            )]
        );
    }

    #[test]
    fn slack_resume_keeps_the_other_end_of_the_window() {
        let path = "/api/conversations.history?channel=general&limit=100&latest=1000&oldest=800&cursor=obsolete";
        assert_eq!(
            slack_boundary(path, "latest", "901.000003"),
            "/api/conversations.history?channel=general&limit=100&oldest=800&latest=901.000003"
        );
        let path = "/api/conversations.replies?channel=general&ts=25.000001&latest=1000&oldest=800";
        assert_eq!(
            slack_boundary(path, "oldest", "901.000003"),
            "/api/conversations.replies?channel=general&ts=25.000001&latest=1000&oldest=901.000003"
        );
    }

    #[test]
    fn teams_cutoff_waits_until_all_reply_timestamps_are_known() {
        let mut chain = serde_json::json!({
            "lastModifiedDateTime": "2026-03-04T10:01:00Z",
            "replies": [{ "lastModifiedDateTime": "2026-03-04T10:04:00Z" }]
        });
        let latest = teams_chain_modified(&chain).unwrap();
        assert_eq!(graph_timestamp(latest).unwrap(), "2026-03-04T10:04:00Z");
        chain["replies@odata.nextLink"] = serde_json::json!("/v1.0/messages?$skiptoken=abc");
        assert_eq!(teams_chain_modified(&chain), None);
        assert!(graph_has_skip_token("/v1.0/messages?%24skiptoken=abc"));
        assert!(!graph_has_skip_token("/v1.0/messages?$top=20"));
    }

    #[test]
    fn result_links_are_restricted_to_provider_message_hosts() {
        assert!(valid_link(
            Source::Slack,
            "https://work.slack.com/archives/C012/p1111"
        ));
        assert!(!valid_link(
            Source::Slack,
            "https://work.slack.com.example.org/archives/C012/p1111"
        ));
        assert!(valid_link(
            Source::Teams,
            "https://teams.microsoft.com/l/message/19%3A1/123"
        ));
        assert!(!valid_link(
            Source::Teams,
            "https://teams.microsoft.com@other.example/l/message/1/2"
        ));
    }
}
