//! Which mail app results open in, and what each one can do.

/// Apps people read mail in. Browsers also register for mail links, so these go first.
const KNOWN: [&str; 12] = [
    "airmail",
    "canary mail",
    "em client",
    "mail",
    "mailbird",
    "mailmate",
    "microsoft outlook",
    "mimestream",
    "spark",
    "spark desktop",
    "superhuman",
    "thunderbird",
];

#[derive(Clone, Debug, PartialEq)]
pub struct MailApp {
    pub name: String,
    pub path: String,
}

impl MailApp {
    pub fn at(path: &str) -> Self {
        let name = std::path::Path::new(path).file_stem().map_or_else(
            || path.to_owned(),
            |name| name.to_string_lossy().into_owned(),
        );
        Self {
            name,
            path: path.to_owned(),
        }
    }

    pub fn known(&self) -> bool {
        let name = self.name.to_ascii_lowercase();
        KNOWN
            .iter()
            .any(|known| name.starts_with(known) && (*known != "mail" || name == "mail"))
    }
}

/// Known mail apps first, then by name, without repeats.
pub fn arrange(paths: impl IntoIterator<Item = String>) -> Vec<MailApp> {
    let mut apps: Vec<_> = paths.into_iter().map(|path| MailApp::at(&path)).collect();
    apps.sort_by_cached_key(|app| {
        (
            !app.known(),
            app.name.to_ascii_lowercase(),
            app.path.clone(),
        )
    });
    apps.dedup_by(|a, b| a.name.eq_ignore_ascii_case(&b.name));
    apps
}

pub fn is_apple_mail(path: &str) -> bool {
    path == "/System/Applications/Mail.app" || path == "/Applications/Mail.app"
}

/// What choosing this app means, shown under the list.
pub fn explain(path: &str) -> String {
    if path.is_empty() {
        "Results open in Gmail or Outlook in your web browser.".into()
    } else if is_apple_mail(path) {
        "Results open the exact message in Apple Mail. The account must be set up there too.".into()
    } else {
        format!(
            "Indexer cannot open a particular message in {} yet, so results still open in \
             your web browser.",
            MailApp::at(path).name
        )
    }
}

/// The link Apple Mail understands for a message's Message-ID header.
pub fn apple_mail_url(message_id: &str) -> Option<String> {
    let id = message_id
        .trim()
        .trim_start_matches('<')
        .trim_end_matches('>');
    if id.is_empty() || id.contains(|c: char| c.is_whitespace() || c.is_control()) {
        return None;
    }
    Some(format!("message://%3C{}%3E", indexer_core::net::escape(id)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mail_apps_come_before_browsers() {
        let apps = arrange(
            [
                "/Applications/Google Chrome.app",
                "/Applications/Spark Desktop.app",
                "/System/Applications/Mail.app",
                "/Applications/Mailplane Helper.app",
                "/Applications/Spark Desktop.app",
            ]
            .map(str::to_owned),
        );
        let names: Vec<_> = apps.iter().map(|app| app.name.as_str()).collect();
        assert_eq!(
            names,
            ["Mail", "Spark Desktop", "Google Chrome", "Mailplane Helper"]
        );
    }

    #[test]
    fn apple_mail_links_carry_the_message_id() {
        assert_eq!(
            apple_mail_url("<a+b@host.example>").as_deref(),
            Some("message://%3Ca%2Bb%40host.example%3E")
        );
        assert_eq!(apple_mail_url("<>"), None);
        assert_eq!(apple_mail_url("a b"), None);
    }
}
