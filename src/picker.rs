use crate::{
    PICKER_REPLY, apps,
    config::{self, InstalledApp, OutlookScope},
    files, gmail, mail_filter, mail_index, matching, microsoft_mail, outlook,
    picker_ui::{PICKER_QUERY_LIMIT, PickerPanel},
};
use std::{
    collections::VecDeque,
    mem::size_of,
    path::PathBuf,
    sync::{
        Arc, RwLock,
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    time::{Duration, Instant},
};

const FILE_CACHE_LIMIT: usize = 128 * 1024;
const APPS_CACHE_LIMIT: usize = 512 * 1024;
const FILE_CACHE_ENTRIES: usize = 6;
const FILE_CACHE_TTL: Duration = Duration::from_secs(12);
const APPS_CACHE_TTL: Duration = Duration::from_secs(300);

type AppList = Arc<[InstalledApp]>;
use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
    UI::WindowsAndMessaging::PostMessageW,
};

fn post_picker_reply(replies: &Sender<Reply>, owner: isize, reply: Reply) {
    if replies.send(reply).is_ok() {
        let _ = unsafe {
            PostMessageW(
                Some(HWND(owner as *mut _)),
                PICKER_REPLY,
                WPARAM(0),
                LPARAM(0),
            )
        };
    }
}

#[derive(Clone, Copy)]
pub enum Mode {
    Search,
    Apps { parent: HWND, digit: usize },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    General,
    Apps,
    Files,
    Mail,
    Messages(Option<crate::messaging::Source>),
    Web,
}

pub fn scoped_query(input: &str) -> (Scope, &str) {
    if let Some(text) = input.strip_prefix("??") {
        return (Scope::Web, text.trim());
    }
    if let Some(query) = mail_filter::scoped_text(input) {
        return (Scope::Mail, query);
    }
    let end = input.find(char::is_whitespace).unwrap_or(input.len());
    let (token, rest) = input.split_at(end);
    match token.to_ascii_lowercase().as_str() {
        "@a" | "@app" => (Scope::Apps, rest.trim()),
        "@d" | "@doc" => (Scope::Files, rest.trim()),
        "@chat" => (Scope::Messages(None), rest.trim()),
        "@slack" => (
            Scope::Messages(Some(crate::messaging::Source::Slack)),
            rest.trim(),
        ),
        "@teams" => (
            Scope::Messages(Some(crate::messaging::Source::Teams)),
            rest.trim(),
        ),
        _ => (Scope::General, input),
    }
}

#[derive(Clone, PartialEq)]
pub enum Entry {
    File(files::FileMatch),
    App(InstalledApp),
    Mail(outlook::Message),
    Message(crate::messaging::Message),
    Calculation(String),
    WebSearch(String),
}

fn same_message(left: &outlook::Message, right: &outlook::Message) -> bool {
    left.entry_id == right.entry_id && left.store_id == right.store_id
}

pub struct Picker {
    pub panel: PickerPanel,
    pub anchor: HWND,
    pub mode: Mode,
    pub pending: u64,
    pub query: String,
    pub apps: Option<AppList>,
    pub visible: Vec<Entry>,
    pub mail_index_count: Option<u64>,
    pub mail_match_mode: mail_filter::MatchMode,
    pub local_mail_capped: bool,
    pub cloud_index_unavailable: bool,
    pub mail_preview: Option<(u64, outlook::Message)>,
    pub(crate) suggestions: MailSuggestions,
}

#[derive(Default)]
pub(crate) struct MailSuggestions {
    query: String,
    selected: usize,
    options: Vec<(&'static str, String)>,
}

fn mail_completions(query: &str) -> Vec<(&'static str, String)> {
    let Some(text) = mail_filter::scoped_text(query) else {
        return Vec::new();
    };
    mail_filter::suggest(text)
        .into_iter()
        .filter_map(|suggestion| {
            let start = query.len() - text.len() + suggestion.start;
            let prefix = &query[..start];
            let separator =
                if suggestion.start == text.len() && !text.is_empty() && !text.ends_with(',') {
                    ", "
                } else if prefix.ends_with(char::is_whitespace) {
                    ""
                } else {
                    " "
                };
            let suffix = if suggestion.phrase.ends_with(':') {
                " "
            } else {
                ""
            };
            let completed = format!("{prefix}{separator}{}{suffix}", suggestion.phrase);
            (completed.encode_utf16().count() <= PICKER_QUERY_LIMIT)
                .then_some((suggestion.phrase, completed))
        })
        .collect()
}

impl Picker {
    pub unsafe fn selected_mail_suggestion(&self) -> Option<&str> {
        self.suggestions
            .options
            .get(self.suggestions.selected)
            .map(|(_, query)| query.as_str())
    }

    pub unsafe fn show_mail_suggestion(&mut self) {
        let query = self.panel.query();
        let state = &mut self.suggestions;
        if !matches!(self.mode, Mode::Search) || state.query == query {
            return;
        }
        let options = mail_completions(&query);
        state.query = query;
        if state.options != options {
            state.options = options;
            state.selected = 0;
            self.panel.show_suggestions(&state.options, state.selected);
        }
    }

    pub unsafe fn move_mail_suggestion(&mut self, right: bool) -> bool {
        let state = &mut self.suggestions;
        let Some(last) = state.options.len().checked_sub(1) else {
            return false;
        };
        if !right && state.selected == 0 {
            return false;
        }
        state.selected = if right {
            (state.selected + 1).min(last)
        } else {
            state.selected.saturating_sub(1)
        };
        self.panel.select_suggestion(state.selected);
        true
    }

    pub unsafe fn close_mail_preview(&mut self, worker: &Worker) {
        if self.mail_preview.take().is_some() {
            worker.cancel_preview();
            self.panel.show_preview(false);
        }
    }

    pub unsafe fn refresh_mail_preview(&mut self, worker: &Worker, serial: &mut u64) {
        let Some(Entry::Mail(message)) =
            self.panel.selected().and_then(|row| self.visible.get(row))
        else {
            self.close_mail_preview(worker);
            return;
        };
        if self
            .mail_preview
            .as_ref()
            .is_some_and(|(_, shown)| same_message(shown, message))
        {
            return;
        }
        *serial += 1;
        let previous = self.mail_preview.replace((*serial, message.clone()));
        self.panel.set_preview_text("Loading message…");
        if previous.is_none() {
            self.panel.show_preview(true);
        }
        worker.preview_mail(*serial, message.clone());
    }

    pub unsafe fn show_search(&mut self, matches: Option<files::Matches>, apps: Option<AppList>) {
        let (scope, query) = scoped_query(&self.query);
        if query.is_empty() && scope != Scope::Apps {
            let (paths, status) = match matches {
                None => (Vec::new(), "Looking up recent files…"),
                Some(matches) if matches.files.is_empty() => (
                    matches.files,
                    if scope == Scope::Files {
                        "Type a file name."
                    } else {
                        "Start typing to find an app or file."
                    },
                ),
                Some(matches) => (
                    matches.files,
                    "Recent files     ↑↓ Select     Enter Open     Ctrl+Enter Folder",
                ),
            };
            self.show(paths.into_iter().map(Entry::File).collect(), status);
            return;
        }
        let pending = matches.is_none();
        let picked = if pending {
            None
        } else {
            self.panel
                .selected()
                .filter(|&index| index > 0)
                .and_then(|index| self.visible.get(index))
                .cloned()
        };
        let fallback = matches.as_ref().is_some_and(|matches| matches.fallback);
        let mut results = if scope == Scope::Files {
            Vec::new()
        } else {
            app_matches(apps.as_deref().unwrap_or_default(), query)
        };
        sort_results(&mut results);
        let results: Vec<_> = results
            .into_iter()
            .map(|(_, _, entry)| entry)
            .chain(
                matches
                    .into_iter()
                    .flat_map(|matches| matches.files.into_iter().map(Entry::File)),
            )
            .collect();
        let limit = if query.contains('*') {
            files::MAX_WILDCARD_RESULTS
        } else {
            90
        };
        let hits = results.len().min(limit);
        let status = if pending {
            if scope == Scope::Apps {
                "Searching apps…"
            } else {
                "Searching files…"
            }
            .to_owned()
        } else if hits == 0 {
            if scope == Scope::Apps {
                "No matching apps.".to_owned()
            } else if scope == Scope::Files {
                "No matching files.".to_owned()
            } else if fallback {
                "No matching apps or files in the index and common folders.".to_owned()
            } else {
                "No matching apps or files.".to_owned()
            }
        } else if query.contains('*') && hits == limit {
            format!("Showing {hits} matches    Enter Open     Ctrl+Enter Folder")
        } else {
            format!("{hits} results     ↑↓ Select     Enter Open     Ctrl+Enter Folder")
        };
        self.show(results.into_iter().take(hits).collect(), &status);
        if let Some(picked) = picked
            && let Some(index) = self.visible.iter().position(|entry| *entry == picked)
        {
            self.panel.select(index);
        }
    }

    pub unsafe fn filter_apps(&mut self) {
        let Some(apps) = self.apps.as_ref() else {
            return;
        };
        let mut results = app_matches(apps, &self.query);
        if !self.query.is_empty() {
            sort_results(&mut results);
        }
        let count = results.len();
        if count == 0 {
            self.show(Vec::new(), "No installed apps match.");
        } else {
            self.show(
                results.into_iter().map(|(_, _, entry)| entry).collect(),
                &format!("{count} apps     ↑↓ Select     Enter Assign     Esc Close"),
            );
        }
    }

    pub unsafe fn show(&mut self, entries: Vec<Entry>, status: &str) {
        use crate::picker_ui::PickerColumns;
        let columns = match (self.mode, scoped_query(&self.query).0) {
            (Mode::Apps { .. }, _) | (_, Scope::Apps) => PickerColumns::Apps,
            (_, Scope::Mail) => PickerColumns::Mail,
            (_, Scope::Messages(_)) => PickerColumns::Messages,
            (_, Scope::Web) => PickerColumns::Web,
            _ => PickerColumns::Files,
        };
        let rows: Vec<_> = entries
            .iter()
            .map(|entry| match entry {
                Entry::App(app) => [
                    app.name.clone(),
                    "App".into(),
                    if columns == PickerColumns::Apps {
                        app.executable.clone().unwrap_or_default()
                    } else {
                        String::new()
                    },
                    String::new(),
                ],
                Entry::File(file) => [
                    file.path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned(),
                    "File".into(),
                    file.modified_label(),
                    file.created_label(),
                ],
                Entry::Mail(mail) => [
                    if mail.subject.is_empty() {
                        "(No subject)".into()
                    } else {
                        mail.subject.clone()
                    },
                    mail.sender.clone(),
                    mail.received.clone(),
                    mail.inbox.clone(),
                ],
                Entry::Message(message) => [
                    message.text.clone(),
                    message.sender.clone(),
                    crate::storage_info::sync_date(message.sent).unwrap_or_default(),
                    format!("{} · {}", message.source.label(), message.location),
                ],
                Entry::Calculation(result) => [
                    result.clone(),
                    "Calculation".into(),
                    String::new(),
                    String::new(),
                ],
                Entry::WebSearch(query) => [
                    query.clone(),
                    "Browser".into(),
                    String::new(),
                    String::new(),
                ],
            })
            .collect();
        let selected = match self.panel.selected().and_then(|row| self.visible.get(row)) {
            Some(Entry::Mail(message)) => entries.iter().position(
                |entry| matches!(entry, Entry::Mail(candidate) if same_message(candidate, message)),
            ),
            _ => None,
        };
        self.visible = entries;
        let show_scopes = matches!(self.mode, Mode::Search) && self.query.is_empty();
        self.panel
            .set_results(&rows, columns, show_scopes, status, selected.unwrap_or(0));
    }

    pub unsafe fn show_local_mail(
        &mut self,
        local: Result<mail_index::Search, String>,
        outlook: bool,
        cloud_error: bool,
    ) {
        self.cloud_index_unavailable = cloud_error;
        if !outlook {
            let Ok(local) = local else {
                self.show(
                    Vec::new(),
                    "Email index unavailable. Check Settings → Search → Email accounts.",
                );
                self.panel.set_index_status("");
                return;
            };
            self.mail_index_count = Some(local.count);
            self.local_mail_capped = local.capped;
            let count = local.messages.len();
            let status = if count == 0 && local.count == 0 {
                "Email index is empty. Check sync in Settings → Search → Email accounts.".into()
            } else if count == 0 {
                "No matching emails.".into()
            } else if local.capped {
                format!("Showing {count} newest matches")
            } else {
                format!("{count} emails    ↑↓ Select    Enter Open")
            };
            self.show(
                local.messages.into_iter().map(Entry::Mail).collect(),
                &status,
            );
            self.show_mail_index("");
            return;
        }
        let body = self.mail_field() == mail_filter::Field::Body;
        let recipients = self.mail_has_recipient_filter();
        let Ok(local) = local else {
            self.panel.set_status(if body {
                "Searching Outlook message bodies…"
            } else if recipients {
                "Searching Outlook recipients…"
            } else {
                "Could not read the local email index. Checking Outlook separately."
            });
            self.panel.set_index_status("Local index unavailable");
            return;
        };
        self.mail_index_count = Some(local.count);
        self.local_mail_capped = local.capped;
        let status = if body {
            "Searching Outlook message bodies…".into()
        } else if recipients {
            "Searching Outlook recipients…".into()
        } else if local.messages.is_empty() {
            "No subject or sender matches in Indexer’s index.".into()
        } else {
            format!("{} local matches    Enter Open", local.messages.len())
        };
        self.show(
            local.messages.into_iter().map(Entry::Mail).collect(),
            &status,
        );
        self.show_mail_index("");
    }

    pub unsafe fn show_mail(&mut self, matches: Result<outlook::Matches, String>) {
        let body = self.mail_field() == mail_filter::Field::Body;
        let recipients = self.mail_has_recipient_filter();
        let Ok(mut matches) = matches else {
            if body {
                self.panel
                    .set_status("Outlook message-body search is unavailable.");
            } else if recipients {
                self.panel
                    .set_status("Outlook recipient search is unavailable.");
            } else if self.mail_index_count.is_some() {
                self.panel.set_status(if self.visible.is_empty() {
                    "No local matches. Classic Outlook could not be reached."
                } else {
                    "Local matches    Enter Open"
                });
            } else {
                self.show(
                    Vec::new(),
                    "Could not read classic Outlook. Check that your Outlook profile is open.",
                );
            }
            self.show_mail_index("Outlook · Unavailable");
            return;
        };
        let selected = self
            .panel
            .selected()
            .and_then(|index| self.visible.get(index))
            .cloned();
        let mut keys: std::collections::HashSet<_> = matches
            .messages
            .iter()
            .map(|mail| (mail.store_id.clone(), mail.entry_id.clone()))
            .collect();
        for entry in &self.visible {
            if let Entry::Mail(mail) = entry
                && keys.insert((mail.store_id.clone(), mail.entry_id.clone()))
            {
                matches.messages.push(mail.clone());
            }
        }
        matches
            .messages
            .sort_by(|a, b| b.received_at.total_cmp(&a.received_at));
        matches.capped |= self.local_mail_capped || matches.messages.len() > outlook::LIMIT;
        matches.messages.truncate(outlook::LIMIT);
        let count = matches.messages.len();
        let inboxes = matches.indexed + matches.metadata_only;
        let mut status = if body && matches.indexed == 0 {
            "Outlook message-body search is unavailable.".to_owned()
        } else if body && count == 0 {
            "No matching message bodies.".to_owned()
        } else if inboxes == 0 && count == 0 {
            "Could not search the selected inboxes.".to_owned()
        } else if count == 0 {
            let scope = match (matches.indexed, matches.metadata_only) {
                (0, _) if recipients => "Recipients checked".to_owned(),
                (0, _) => "Subject/sender only".to_owned(),
                (_, 0) => "Body search used".to_owned(),
                (indexed, _) => format!("Body search in {indexed}"),
            };
            let inbox = if inboxes == 1 { "inbox" } else { "inboxes" };
            format!("No matches in {inboxes} {inbox}. {scope}.")
        } else if matches.capped {
            format!("Showing {count} newest matches")
        } else {
            format!("{count} emails    ↑↓ Select    Enter Open")
        };
        if matches.unavailable > 0 {
            status.push_str(&format!("    {} unavailable", matches.unavailable));
        }
        let index_status = match (matches.indexed, matches.metadata_only) {
            (0, 0) => "Outlook · No inboxes read",
            (0, _) if recipients => "Outlook recipients checked",
            (0, _) => "Subject and sender only",
            (_, 0) => "Outlook index used",
            (_, _) => "Outlook index used in part",
        };
        self.show(
            matches.messages.into_iter().map(Entry::Mail).collect(),
            &status,
        );
        if let Some(selected) = selected
            && let Some(index) = self
                .visible
                .iter()
                .position(|entry| match (entry, &selected) {
                    (Entry::Mail(a), Entry::Mail(b)) => {
                        a.store_id == b.store_id && a.entry_id == b.entry_id
                    }
                    _ => *entry == selected,
                })
        {
            self.panel.select(index);
        }
        self.show_mail_index(index_status);
    }

    fn mail_field(&self) -> mail_filter::Field {
        mail_filter::scoped_text(&self.query).map_or(mail_filter::Field::Anywhere, |query| {
            mail_filter::Query::parse(query).filters.field
        })
    }

    fn mail_has_recipient_filter(&self) -> bool {
        mail_filter::scoped_text(&self.query)
            .is_some_and(|query| mail_filter::Query::parse(query).searches_recipients())
    }

    pub unsafe fn show_mail_index(&self, fallback: &str) {
        if self.cloud_index_unavailable {
            self.panel
                .set_index_status("A connected email index is unavailable");
            return;
        }
        match self.mail_index_count {
            Some(0) => self.panel.set_index_status("Local index is empty"),
            Some(count) => self
                .panel
                .set_index_status(&format!("{count} indexed by Indexer")),
            None => self.panel.set_index_status(fallback),
        }
    }
}

type Scored = (matching::Rank, String, Entry);

fn app_matches(apps: &[InstalledApp], query: &str) -> Vec<Scored> {
    apps.iter()
        .filter_map(|app| {
            let rank = matching::score(query, &app.name, true)?;
            Some((rank, app.name.to_lowercase(), Entry::App(app.clone())))
        })
        .collect()
}

fn sort_results(results: &mut [Scored]) {
    results.sort_by(|(score_a, name_a, _), (score_b, name_b, _)| {
        score_a.cmp(score_b).then_with(|| name_a.cmp(name_b))
    });
}

pub enum Request {
    Messages {
        id: u64,
        query: String,
        source: Option<crate::messaging::Source>,
        preferences: crate::messaging::Preferences,
    },
    Search {
        id: u64,
        query: String,
        recent_days: u16,
        scope: Scope,
    },
    Apps {
        id: u64,
    },
    MailApps {
        id: u64,
    },
}

pub enum OutlookRequest {
    Mail {
        id: u64,
        query: mail_filter::Query,
        inboxes: Vec<String>,
        scope: OutlookScope,
        include_cloud: bool,
    },
    Inboxes {
        id: u64,
    },
    Open {
        message: outlook::Message,
        preferred: Option<InstalledApp>,
    },
    Preview {
        id: u64,
        message: outlook::Message,
    },
}

pub enum CloudLogin {
    /// The OAuth client file, or none for the built-in registration.
    Google(Option<PathBuf>),
    Microsoft(String),
}

#[derive(Clone, Copy)]
pub enum CloudSource {
    Google,
    Microsoft,
}

impl CloudSource {
    fn connected(self) -> bool {
        match self {
            Self::Google => gmail::connected(),
            Self::Microsoft => microsoft_mail::connected(),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Google => "Gmail",
            Self::Microsoft => "Microsoft mail",
        }
    }
}

enum CloudRequest {
    Connect(u64, CloudLogin),
    Disconnect(u64),
    Refresh,
}

enum IndexRequest {
    Refresh {
        id: u64,
        inboxes: Vec<String>,
        scope: OutlookScope,
        automatic: bool,
    },
    Inspect {
        id: u64,
        inboxes: Vec<String>,
        scope: OutlookScope,
    },
    Prune(Vec<String>),
}

impl Request {
    fn id(&self) -> u64 {
        match self {
            Self::Search { id, .. }
            | Self::Messages { id, .. }
            | Self::Apps { id }
            | Self::MailApps { id } => *id,
        }
    }
}

pub enum Reply {
    MessagingStatus {
        source: crate::messaging::Source,
        status: String,
        busy: bool,
    },
    Messages {
        id: u64,
        matches: Result<crate::messaging::Matches, String>,
    },
    CloudFolders {
        status: crate::cloud_folders::Status,
        busy: bool,
    },
    ManualMailSync {
        source: CloudSource,
        status: String,
    },
    StorageInfo {
        window: isize,
        info: Result<crate::storage_info::StorageInfo, String>,
    },
    Search {
        id: u64,
        matches: files::Matches,
        apps: Option<AppList>,
    },
    Apps {
        id: u64,
        apps: Result<AppList, String>,
    },
    Mail {
        id: u64,
        matches: Result<outlook::Matches, String>,
    },
    LocalMail {
        id: u64,
        matches: Result<mail_index::Search, String>,
        outlook: bool,
        cloud_error: bool,
    },
    CloudStatus {
        source: CloudSource,
        status: String,
        busy: bool,
        index_changed: bool,
    },
    Inboxes {
        id: u64,
        names: Result<Vec<String>, String>,
    },
    IndexProgress {
        id: u64,
        done: usize,
        total: usize,
        indexed: u64,
    },
    IndexResult {
        id: u64,
        result: Result<Option<mail_index::Refresh>, String>,
    },
    IndexCount {
        id: u64,
        count: Result<Vec<(String, u64)>, String>,
    },
    MailApps(Result<AppList, String>),
    MailOpenFailed,
    MailPreview {
        id: u64,
        preview: Option<outlook::Preview>,
    },
}

pub struct Worker {
    pub cloud_folders: crate::cloud_folders::Worker,
    storage_replies: Sender<Reply>,
    pub messaging: [crate::messaging::Worker; 2],
    owner: isize,
    requests: Sender<Request>,
    message_requests: Sender<Request>,
    outlook_requests: Sender<OutlookRequest>,
    open_mail_requests: Sender<(outlook::Message, Option<InstalledApp>)>,
    local_mail_requests: Sender<OutlookRequest>,
    index_requests: Sender<IndexRequest>,
    google: CloudWorker,
    microsoft: CloudWorker,
    pub replies: Receiver<Reply>,
    ticket: Arc<AtomicU64>,
    setup_ticket: Arc<AtomicU64>,
    preview_ticket: Arc<AtomicU64>,
    cached_apps: Arc<RwLock<Option<AppList>>>,
}

#[derive(Default)]
struct FileCache {
    entries: VecDeque<CachedFiles>,
    bytes: usize,
}

struct CachedFiles {
    query: String,
    recent_days: u16,
    documents_only: bool,
    matches: files::Matches,
    expires: Instant,
    bytes: usize,
}

impl FileCache {
    fn expire(&mut self, now: Instant) {
        while self
            .entries
            .front()
            .is_some_and(|entry| entry.expires <= now)
        {
            self.evict();
        }
    }

    fn evict(&mut self) {
        if let Some(entry) = self.entries.pop_front() {
            self.bytes -= entry.bytes;
        }
    }

    fn get(
        &mut self,
        query: &str,
        recent_days: u16,
        documents_only: bool,
    ) -> Option<&files::Matches> {
        self.expire(Instant::now());
        let query = query.to_lowercase();
        self.entries
            .iter()
            .find(|entry| {
                entry.query == query
                    && entry.recent_days == recent_days
                    && entry.documents_only == documents_only
            })
            .map(|entry| &entry.matches)
    }

    fn remember(
        &mut self,
        query: &str,
        recent_days: u16,
        documents_only: bool,
        matches: &files::Matches,
    ) {
        if matches.files.is_empty() {
            return;
        }
        let query = query.to_lowercase();
        let bytes = size_of::<CachedFiles>()
            + query.capacity()
            + matches.files.capacity() * size_of::<files::FileMatch>()
            + matches
                .files
                .iter()
                .map(|file| file.path.capacity())
                .sum::<usize>();
        if bytes > FILE_CACHE_LIMIT {
            return;
        }
        let now = Instant::now();
        self.expire(now);
        while self.entries.len() >= FILE_CACHE_ENTRIES || self.bytes + bytes > FILE_CACHE_LIMIT {
            self.evict();
        }
        self.entries.push_back(CachedFiles {
            query,
            recent_days,
            documents_only,
            matches: matches.clone(),
            expires: now + FILE_CACHE_TTL,
            bytes,
        });
        self.bytes += bytes;
    }

    fn next_expiry(&self) -> Option<Instant> {
        self.entries.front().map(|entry| entry.expires)
    }
}

fn app_cache_cost(apps: &[InstalledApp]) -> usize {
    std::mem::size_of_val(apps)
        + apps
            .iter()
            .map(|app| {
                app.name.capacity()
                    + app.id.capacity()
                    + app.executable.as_ref().map_or(0, String::capacity)
            })
            .sum::<usize>()
}

enum CachedApps {
    Memory(AppList),
    Disk(PathBuf),
}

impl CachedApps {
    fn new(apps: AppList) -> Result<Self, String> {
        if app_cache_cost(&apps) <= APPS_CACHE_LIMIT {
            return Ok(Self::Memory(apps));
        }
        let path = config::data_directory()?.join("app-catalog.json");
        let bytes = serde_json::to_vec(apps.as_ref()).map_err(|error| error.to_string())?;
        config::write_atomic(&path, &bytes)?;
        Ok(Self::Disk(path))
    }

    fn memory(&self) -> Option<AppList> {
        match self {
            Self::Memory(apps) => Some(apps.clone()),
            Self::Disk(_) => None,
        }
    }

    fn read(&self) -> Result<AppList, String> {
        match self {
            Self::Memory(apps) => Ok(apps.clone()),
            Self::Disk(path) => {
                let file = std::fs::File::open(path).map_err(|error| error.to_string())?;
                serde_json::from_reader::<_, Vec<InstalledApp>>(std::io::BufReader::new(file))
                    .map(Into::into)
                    .map_err(|error| error.to_string())
            }
        }
    }
}

fn next_request(
    requests: &Receiver<Request>,
    expiry: Option<Instant>,
) -> Result<Option<Request>, ()> {
    if let Some(expiry) = expiry {
        match requests.recv_timeout(expiry.saturating_duration_since(Instant::now())) {
            Ok(request) => Ok(Some(request)),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => Err(()),
        }
    } else {
        requests.recv().map(Some).map_err(|_| ())
    }
}

fn combine_mail(
    sources: [Option<Result<mail_index::Search, String>>; 3],
) -> Result<mail_index::Search, String> {
    let mut any_index = false;
    let mut error = None;
    let mut combined = mail_index::Search {
        messages: Vec::new(),
        count: 0,
        capped: false,
    };
    for result in sources.into_iter().flatten() {
        match result {
            Ok(index) => {
                any_index = true;
                combined.messages.extend(index.messages);
                combined.count += index.count;
                combined.capped |= index.capped;
            }
            Err(reason) => error = Some(reason),
        }
    }
    if !any_index {
        return Err(error.unwrap_or_else(|| "No mail index is enabled.".into()));
    }
    combined
        .messages
        .sort_by(|a, b| b.received_at.total_cmp(&a.received_at));
    combined.capped |= combined.messages.len() > outlook::LIMIT;
    combined.messages.truncate(outlook::LIMIT);
    Ok(combined)
}

struct CloudWorker {
    requests: Sender<CloudRequest>,
    generation: Arc<AtomicU64>,
}

impl CloudWorker {
    fn start(source: CloudSource, owner: isize, replies: Sender<Reply>) -> Self {
        let (requests, receive) = mpsc::channel::<CloudRequest>();
        let generation = Arc::new(AtomicU64::new(0));
        let active = Arc::clone(&generation);
        std::thread::spawn(move || {
            let post = |status, busy, index_changed| {
                post_picker_reply(
                    &replies,
                    owner,
                    Reply::CloudStatus {
                        source,
                        status,
                        busy,
                        index_changed,
                    },
                )
            };
            let mut generation = 0;
            let mut sync_now = source.connected();
            let mut manual = false;
            loop {
                if sync_now {
                    let cancelled = || active.load(Ordering::Acquire) != generation;
                    let progress = |count| {
                        if !cancelled() {
                            post(
                                format!("Indexing {}… {count} messages processed", source.label()),
                                false,
                                false,
                            );
                        }
                    };
                    let result = match source {
                        CloudSource::Google => gmail::sync(cancelled, progress),
                        CloudSource::Microsoft => microsoft_mail::sync(cancelled, progress),
                    };
                    let synced = result.is_ok();
                    let status = result.unwrap_or_else(|error| error);
                    if !cancelled() {
                        post(status.clone(), false, synced);
                    }
                    if manual {
                        post_picker_reply(
                            &replies,
                            owner,
                            Reply::ManualMailSync {
                                source,
                                status: if cancelled() {
                                    format!("{} sync stopped.", source.label())
                                } else {
                                    status
                                },
                            },
                        );
                    }
                }
                manual = false;
                let request = if source.connected() {
                    receive.recv_timeout(Duration::from_secs(120))
                } else {
                    receive.recv().map_err(|_| RecvTimeoutError::Disconnected)
                };
                sync_now = match request {
                    Ok(CloudRequest::Connect(id, login)) => {
                        generation = id;
                        post("Waiting for sign-in in your browser…".into(), true, false);
                        let result = match login {
                            CloudLogin::Google(path) => {
                                gmail::connect(owner, path.as_deref()).map(|_| ())
                            }
                            CloudLogin::Microsoft(client_id) => {
                                microsoft_mail::connect(owner, client_id)
                            }
                        };
                        if let Err(error) = result {
                            post(error, false, false);
                            false
                        } else {
                            true
                        }
                    }
                    Ok(CloudRequest::Disconnect(id)) => {
                        generation = id;
                        let result = match source {
                            CloudSource::Google => gmail::disconnect(),
                            CloudSource::Microsoft => microsoft_mail::disconnect(),
                        };
                        let cleared = result.is_ok();
                        post(
                            result.map_or_else(
                                |error| error,
                                |_| {
                                    format!("{} disconnected. Local index cleared.", source.label())
                                },
                            ),
                            false,
                            cleared,
                        );
                        false
                    }
                    Ok(CloudRequest::Refresh) => {
                        manual = true;
                        true
                    }
                    Err(RecvTimeoutError::Disconnected) => break,
                    Err(RecvTimeoutError::Timeout) => source.connected(),
                };
            }
        });
        Self {
            requests,
            generation,
        }
    }
}

impl Worker {
    pub fn start(
        owner: HWND,
        recent_days: u16,
        preferences: Option<crate::cloud_folders::Preferences>,
        messaging_preferences: Option<crate::messaging::Preferences>,
    ) -> Self {
        let (send, requests) = mpsc::channel::<Request>();
        let (message_requests, messages) = mpsc::channel::<Request>();
        let (send_outlook, outlook_requests) = mpsc::channel::<OutlookRequest>();
        let (send_local, local_requests) = mpsc::channel::<OutlookRequest>();
        let (send_actions, action_requests) = mpsc::channel::<OutlookRequest>();
        let (send_open, open_requests) =
            mpsc::channel::<(outlook::Message, Option<InstalledApp>)>();
        let (send_index, index_requests) = mpsc::channel::<IndexRequest>();
        let (replies, receive) = mpsc::channel();
        let ticket = Arc::new(AtomicU64::new(0));
        let setup_ticket = Arc::new(AtomicU64::new(0));
        let active = Arc::clone(&ticket);
        let cached_apps = Arc::new(RwLock::new(None));
        let shared_apps = Arc::clone(&cached_apps);
        let owner = owner.0 as isize;
        let cloud_replies = replies.clone();
        let storage_replies = replies.clone();
        let messaging = crate::messaging::Source::ALL.map(|source| {
            let replies = replies.clone();
            crate::messaging::Worker::start(
                source,
                owner,
                messaging_preferences.map(|preferences| preferences.enabled(source)),
                move |status, busy| {
                    post_picker_reply(
                        &replies,
                        owner,
                        Reply::MessagingStatus {
                            source,
                            status,
                            busy,
                        },
                    );
                },
            )
        });
        let cloud_folders =
            crate::cloud_folders::Worker::start(preferences, move |status, busy| {
                post_picker_reply(&cloud_replies, owner, Reply::CloudFolders { status, busy });
            });
        let message_replies = replies.clone();
        let message_ticket = Arc::clone(&ticket);
        std::thread::spawn(move || {
            while let Ok(mut request) = messages.recv() {
                while let Ok(next) = messages.recv_timeout(Duration::from_millis(150)) {
                    request = next;
                }
                let Request::Messages {
                    id,
                    query,
                    source,
                    preferences,
                } = request
                else {
                    continue;
                };
                let cancelled = || message_ticket.load(Ordering::Acquire) != id;
                if !cancelled() {
                    let matches = crate::messaging::search(preferences, source, &query, cancelled);
                    if !cancelled() {
                        post_picker_reply(&message_replies, owner, Reply::Messages { id, matches });
                    }
                }
            }
        });
        let (cloud_snapshot, cloud_revision) = cloud_folders.shared();
        let index_replies = replies.clone();
        let active_setup = setup_ticket.clone();
        std::thread::spawn(move || unsafe {
            let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
            let post = |reply| {
                if index_replies.send(reply).is_ok() {
                    let _ = PostMessageW(
                        Some(HWND(owner as *mut _)),
                        PICKER_REPLY,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            };
            while let Ok(request) = index_requests.recv() {
                match request {
                    IndexRequest::Refresh {
                        id,
                        inboxes,
                        scope,
                        automatic,
                    } => {
                        let cancelled = || active_setup.load(Ordering::Acquire) != id;
                        if cancelled() {
                            continue;
                        }
                        let result = mail_index::refresh(
                            &inboxes,
                            scope,
                            automatic,
                            cancelled,
                            |done, total, indexed| {
                                post(Reply::IndexProgress {
                                    id,
                                    done,
                                    total,
                                    indexed,
                                });
                            },
                        );
                        if !cancelled() {
                            post(Reply::IndexResult { id, result });
                        }
                    }
                    IndexRequest::Inspect { id, inboxes, scope } => {
                        post(Reply::IndexCount {
                            id,
                            count: mail_index::saved_counts(&inboxes, scope),
                        });
                    }
                    IndexRequest::Prune(inboxes) => {
                        let _ = mail_index::prune_saved_index(&inboxes);
                    }
                }
            }
            if com {
                CoUninitialize();
            }
        });
        let google = CloudWorker::start(CloudSource::Google, owner, replies.clone());
        let microsoft = CloudWorker::start(CloudSource::Microsoft, owner, replies.clone());
        let local_replies = replies.clone();
        let local_ticket = ticket.clone();
        std::thread::spawn(move || {
            while let Ok(request @ OutlookRequest::Mail { .. }) = local_requests.recv() {
                let OutlookRequest::Mail {
                    id,
                    query,
                    inboxes,
                    scope,
                    include_cloud,
                } = &request
                else {
                    unreachable!()
                };
                let cancelled = || local_ticket.load(Ordering::Acquire) != *id;
                if cancelled() {
                    continue;
                }
                let use_outlook = !inboxes.is_empty();
                let outlook = use_outlook.then(|| {
                    mail_index::database_path()
                        .and_then(|path| mail_index::OutlookIndex::open(&path, false))
                        .and_then(|db| db.search_filtered(query, inboxes, *scope, cancelled))
                });
                let gmail = (*include_cloud && !cancelled() && gmail::connected())
                    .then(|| gmail::search(query, cancelled));
                let microsoft = (*include_cloud && !cancelled() && microsoft_mail::connected())
                    .then(|| microsoft_mail::search(query, cancelled));
                if cancelled() {
                    continue;
                }
                let cloud_error = [&gmail, &microsoft]
                    .iter()
                    .any(|result| result.as_ref().is_some_and(Result::is_err));
                let matches = combine_mail([outlook, gmail, microsoft]);
                post_picker_reply(
                    &local_replies,
                    owner,
                    Reply::LocalMail {
                        id: *id,
                        matches,
                        outlook: use_outlook,
                        cloud_error,
                    },
                );
                if use_outlook
                    && (query.filters != mail_filter::Filters::default()
                        || !query.text.chars().all(|c| c == '*')
                        || !query.field_filters.is_empty())
                {
                    let _ = send_outlook.send(request);
                }
            }
        });
        let open_replies = replies.clone();
        std::thread::spawn(move || unsafe {
            let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
            while let Ok((message, preferred)) = open_requests.recv() {
                if !crate::mail_app::open(HWND(owner as *mut _), &message, preferred.as_ref()) {
                    post_picker_reply(&open_replies, owner, Reply::MailOpenFailed);
                }
            }
            if com {
                CoUninitialize();
            }
        });
        let action_replies = replies.clone();
        let preview_ticket = Arc::new(AtomicU64::new(0));
        let active_preview = Arc::clone(&preview_ticket);
        std::thread::spawn(move || unsafe {
            let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
            while let Ok(request) = action_requests.recv() {
                let reply = match request {
                    OutlookRequest::Inboxes { id } => Some(Reply::Inboxes {
                        id,
                        names: outlook::inbox_names().map_err(|error| error.to_string()),
                    }),
                    OutlookRequest::Open { .. } => None,
                    OutlookRequest::Preview { id, message } => {
                        if active_preview.load(Ordering::Acquire) != id {
                            continue;
                        }
                        let preview = if gmail::is_gmail(&message) {
                            gmail::preview(&message).ok()
                        } else if microsoft_mail::is_microsoft(&message) {
                            microsoft_mail::preview(&message).ok()
                        } else {
                            outlook::preview(&message).ok()
                        };
                        (active_preview.load(Ordering::Acquire) == id)
                            .then_some(Reply::MailPreview { id, preview })
                    }
                    OutlookRequest::Mail { .. } => None,
                };
                if let Some(reply) = reply {
                    post_picker_reply(&action_replies, owner, reply);
                }
            }
            if com {
                CoUninitialize();
            }
        });
        let outlook_replies = replies.clone();
        let outlook_ticket = ticket.clone();
        std::thread::spawn(move || unsafe {
            let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
            let post = |reply| {
                if outlook_replies.send(reply).is_ok() {
                    let _ = PostMessageW(
                        Some(HWND(owner as *mut _)),
                        PICKER_REPLY,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            };
            let mut next = outlook_requests.recv().ok();
            while let Some(mut request) = next.take() {
                while matches!(request, OutlookRequest::Mail { .. }) {
                    let Ok(newer) = outlook_requests.recv_timeout(Duration::from_millis(150))
                    else {
                        break;
                    };
                    request = newer;
                }
                let reply = match request {
                    OutlookRequest::Mail {
                        id,
                        query,
                        inboxes,
                        scope,
                        ..
                    } => {
                        let cancelled = || outlook_ticket.load(Ordering::Acquire) != id;
                        if cancelled() {
                            None
                        } else {
                            let matches =
                                outlook::search(&query, &inboxes, scope, cancelled, |_, _| {})
                                    .map_err(|error| error.to_string());
                            (!cancelled()).then_some(Reply::Mail { id, matches })
                        }
                    }
                    _ => None,
                };
                if let Some(reply) = reply {
                    post(reply);
                }
                next = outlook_requests.recv().ok();
            }
            if com {
                CoUninitialize();
            }
        });
        std::thread::spawn(move || unsafe {
            let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
            let mut installed_cache: Option<CachedApps> = None;
            let mut refresh_apps = Instant::now();
            let mut file_cache = FileCache::default();
            let mut revision = 0;
            let mut warm_recent = recent_days;
            loop {
                let now = Instant::now();
                file_cache.expire(now);
                if now >= refresh_apps {
                    if let Ok(apps) = apps::installed().map(AppList::from)
                        && let Ok(cached) = CachedApps::new(apps)
                    {
                        *shared_apps.write().unwrap() = cached.memory();
                        installed_cache = Some(cached);
                    }
                    refresh_apps = Instant::now()
                        + if installed_cache.is_some() {
                            APPS_CACHE_TTL
                        } else {
                            Duration::from_secs(30)
                        };
                }
                if warm_recent != 0 && active.load(Ordering::Acquire) == 0 {
                    let days = std::mem::take(&mut warm_recent);
                    let cloud = cloud_snapshot.read().unwrap().clone();
                    let matches = files::search("", days, false, &cloud, || {
                        active.load(Ordering::Acquire) != 0
                    });
                    if active.load(Ordering::Acquire) == 0 {
                        file_cache.remember("", days, false, &matches);
                    }
                }
                warm_recent = 0;
                let expiry = Some(
                    file_cache
                        .next_expiry()
                        .map_or(refresh_apps, |next| next.min(refresh_apps)),
                );
                let Ok(next) = next_request(&requests, expiry) else {
                    break;
                };
                let Some(mut request) = next else {
                    continue;
                };
                while matches!(&request, Request::Search { query, scope, .. } if *scope != Scope::Apps && !query.is_empty() && file_cache.get(query, 0, *scope == Scope::Files).is_none())
                {
                    let Ok(next) = requests.recv_timeout(Duration::from_millis(150)) else {
                        break;
                    };
                    request = next;
                }
                let id = request.id();
                let cancelled = || active.load(Ordering::Acquire) != id;
                if cancelled() {
                    continue;
                }
                let find_apps = || {
                    if let Some(Ok(apps)) = installed_cache.as_ref().map(CachedApps::read) {
                        return Ok(apps);
                    }
                    apps::installed()
                        .map(AppList::from)
                        .map_err(|error| error.to_string())
                };
                if cancelled() {
                    continue;
                }
                let reply = match request {
                    Request::Messages { .. } => {
                        unreachable!("message searches use their own worker")
                    }
                    Request::Search {
                        query,
                        recent_days,
                        scope,
                        ..
                    } => {
                        let days = if query.is_empty() { recent_days } else { 0 };
                        let apps = (scope == Scope::Apps
                            || (scope == Scope::General && !query.is_empty()))
                        .then(|| find_apps().ok())
                        .flatten();
                        let documents = scope == Scope::Files;
                        let current_revision = cloud_revision.load(Ordering::Acquire);
                        if revision != current_revision {
                            file_cache = FileCache::default();
                            revision = current_revision;
                        }
                        let matches = if scope == Scope::Apps {
                            files::Matches {
                                files: Vec::new(),
                                fallback: false,
                            }
                        } else if let Some(matches) =
                            file_cache.get(&query, days, documents).cloned()
                        {
                            matches
                        } else {
                            let cloud = cloud_snapshot.read().unwrap().clone();
                            let matches = files::search(&query, days, documents, &cloud, cancelled);
                            if !cancelled() {
                                file_cache.remember(&query, days, documents, &matches);
                            }
                            matches
                        };
                        Reply::Search { id, matches, apps }
                    }
                    Request::Apps { .. } => Reply::Apps {
                        id,
                        apps: find_apps(),
                    },
                    Request::MailApps { .. } => Reply::MailApps(find_apps()),
                };
                if !cancelled() && replies.send(reply).is_ok() {
                    let _ = PostMessageW(
                        Some(HWND(owner as *mut _)),
                        PICKER_REPLY,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
            if com {
                CoUninitialize();
            }
        });
        Self {
            cloud_folders,
            storage_replies,
            messaging,
            owner,
            requests: send,
            message_requests,
            outlook_requests: send_actions,
            open_mail_requests: send_open,
            local_mail_requests: send_local,
            index_requests: send_index,
            google,
            microsoft,
            replies: receive,
            ticket,
            setup_ticket,
            preview_ticket,
            cached_apps,
        }
    }

    pub fn inspect_storage(&self, window: HWND) {
        let window = window.0 as isize;
        let owner = self.owner;
        let replies = self.storage_replies.clone();
        std::thread::spawn(move || {
            let info = crate::storage_info::collect();
            post_picker_reply(&replies, owner, Reply::StorageInfo { window, info });
        });
    }

    pub fn send(&self, request: Request) {
        self.ticket.store(request.id(), Ordering::Release);
        let worker = if matches!(request, Request::Messages { .. }) {
            &self.message_requests
        } else {
            &self.requests
        };
        let _ = worker.send(request);
    }

    pub fn send_outlook(&self, request: OutlookRequest) {
        match request {
            OutlookRequest::Mail { id, .. } => {
                self.ticket.store(id, Ordering::Release);
                let _ = self.local_mail_requests.send(request);
            }
            OutlookRequest::Open { message, preferred } => {
                let _ = self.open_mail_requests.send((message, preferred));
            }
            _ => {
                let _ = self.outlook_requests.send(request);
            }
        }
    }

    pub fn connect_mail(&self, login: CloudLogin) {
        let worker = match &login {
            CloudLogin::Google(_) => &self.google,
            CloudLogin::Microsoft(_) => &self.microsoft,
        };
        let id = worker.generation.fetch_add(1, Ordering::AcqRel) + 1;
        let _ = worker.requests.send(CloudRequest::Connect(id, login));
    }

    pub fn sync_mail_now(&self, source: CloudSource) {
        let worker = match source {
            CloudSource::Google => &self.google,
            CloudSource::Microsoft => &self.microsoft,
        };
        let _ = worker.requests.send(CloudRequest::Refresh);
    }

    pub fn disconnect_mail(&self, source: CloudSource) {
        let worker = match source {
            CloudSource::Google => &self.google,
            CloudSource::Microsoft => &self.microsoft,
        };
        let id = worker.generation.fetch_add(1, Ordering::AcqRel) + 1;
        let _ = worker.requests.send(CloudRequest::Disconnect(id));
    }

    pub fn preview_mail(&self, id: u64, message: outlook::Message) {
        self.preview_ticket.store(id, Ordering::Release);
        self.send_outlook(OutlookRequest::Preview { id, message });
    }

    pub fn cancel_preview(&self) {
        self.preview_ticket.store(0, Ordering::Release);
    }

    pub fn refresh_index(
        &self,
        id: u64,
        inboxes: Vec<String>,
        scope: OutlookScope,
        automatic: bool,
    ) {
        self.setup_ticket.store(id, Ordering::Release);
        let _ = self.index_requests.send(IndexRequest::Refresh {
            id,
            inboxes,
            scope,
            automatic,
        });
    }

    pub fn inspect_index(&self, id: u64, inboxes: Vec<String>, scope: OutlookScope) {
        let _ = self
            .index_requests
            .send(IndexRequest::Inspect { id, inboxes, scope });
    }

    pub fn prune_index(&self, inboxes: Vec<String>) {
        let _ = self.index_requests.send(IndexRequest::Prune(inboxes));
    }

    pub fn cancel(&self) {
        self.ticket.store(0, Ordering::Release);
    }

    pub fn cached_apps(&self) -> Option<AppList> {
        self.cached_apps.read().unwrap().clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn different_recent_file_windows_are_cached_separately() {
        let mut cache = FileCache::default();
        let recent = files::Matches {
            files: vec![files::FileMatch::new(
                PathBuf::from("report.pbix"),
                None,
                None,
            )],
            fallback: false,
        };
        cache.remember("", 7, false, &recent);
        assert_eq!(cache.get("", 7, false).unwrap().files, recent.files);
        assert!(cache.get("", 7, true).is_none());
        assert!(cache.get("", 30, false).is_none());
        assert!(cache.get("report", 0, false).is_none());
        cache.expire(Instant::now() + FILE_CACHE_TTL);
        assert!(cache.get("", 7, false).is_none());
        assert_eq!(cache.bytes, 0);
    }

    #[test]
    fn only_exact_leading_tokens_change_search_scope() {
        assert_eq!(scoped_query("@APP Brave"), (Scope::Apps, "Brave"));
        assert_eq!(
            scoped_query("@chat road map"),
            (Scope::Messages(None), "road map")
        );
        assert_eq!(
            scoped_query("@Teams invoice"),
            (
                Scope::Messages(Some(crate::messaging::Source::Teams)),
                "invoice"
            )
        );
        assert_eq!(scoped_query("@slack.docx").0, Scope::General);
        assert!(scoped_query("@a").0 == Scope::Apps);
        assert_eq!(scoped_query("@doc *.pdf"), (Scope::Files, "*.pdf"));
        assert_eq!(scoped_query("@d model"), (Scope::Files, "model"));
        assert_eq!(scoped_query("@outlook invoice"), (Scope::Mail, "invoice"));
        assert_eq!(scoped_query("@m\tCC: Ana"), (Scope::Mail, "CC: Ana"));
        assert_eq!(scoped_query("@MAIL"), (Scope::Mail, ""));
        assert_eq!(scoped_query("@O invoice"), (Scope::Mail, "invoice"));
        assert_eq!(scoped_query("?? amazon"), (Scope::Web, "amazon"));
        assert_eq!(scoped_query("??"), (Scope::Web, ""));
        assert_eq!(
            scoped_query("note ?? question"),
            (Scope::General, "note ?? question")
        );
        for ordinary in [
            "@mail.docx",
            "@mail@example.com",
            "@mailbox",
            "report @m",
            "@outlook.docx",
        ] {
            assert_eq!(scoped_query(ordinary), (Scope::General, ordinary));
        }
        assert_eq!(
            scoped_query("@domain report"),
            (Scope::General, "@domain report")
        );
        assert_eq!(scoped_query("report @a"), (Scope::General, "report @a"));
    }
}

#[cfg(test)]
mod mail_completion_tests {
    use super::*;

    #[test]
    fn both_mail_aliases_offer_all_thirteen_completions() {
        for alias in ["@m", "@mail"] {
            let options = mail_completions(alias);
            assert_eq!(options.len(), 13);
            assert_eq!(options[0], ("from:", format!("{alias} from: ")));
            assert_eq!(
                options[12],
                (
                    "without attachments",
                    format!("{alias} without attachments")
                )
            );
        }
        assert!(mail_completions("@a").is_empty());
    }

    #[test]
    fn accepting_a_second_filter_preserves_the_first_and_the_search_text() {
        let options = mail_completions("@mail ecoembes today");
        let (_, completed) = options
            .iter()
            .find(|(label, _)| *label == "with attachments")
            .unwrap();
        assert_eq!(completed, "@mail ecoembes today, with attachments");
        let query = mail_filter::Query::parse(mail_filter::scoped_text(completed).unwrap());
        assert_eq!(query.text, "ecoembes");
        assert_eq!(query.filters.received, mail_filter::Received::Today);
        assert_eq!(query.filters.attachments, mail_filter::Attachments::With);
        assert_eq!(mail_completions(completed).len(), 7);

        let options = mail_completions("@m from: Luis");
        let (_, completed) = options.iter().find(|(label, _)| *label == "to:").unwrap();
        assert_eq!(completed, "@m from: Luis, to: ");
    }

    #[test]
    fn completes_a_bilingual_alias_without_replacing_the_search_terms() {
        let options = mail_completions("@mail José, ult");
        assert!(options.iter().any(|(phrase, query)| {
            *phrase == "últimos 7 días" && query == "@mail José, últimos 7 días"
        }));
        let options = mail_completions("@m p");
        assert!(options.iter().any(|(phrase, _)| *phrase == "para:"));
        assert!(options.iter().any(|(phrase, _)| *phrase == "en el cuerpo"));
        assert!(options.iter().all(|(phrase, _)| phrase.contains('p')));
        assert!(options.len() < 13);
    }
}
