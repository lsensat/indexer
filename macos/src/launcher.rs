//! What the launcher shows for a query. The window that draws it is in `native`.

use indexer_core::{
    calculator,
    matching::{self, Rank},
};
use std::path::{Path, PathBuf};

pub const MAX_RESULTS: usize = 8;
/// Applications leave room for files when both match.
const MAX_APPS: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Answer,
    App,
    File,
    Mail,
    Chat,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub kind: Kind,
    pub title: String,
    pub subtitle: String,
    /// The path to open, or the text to copy for an answer.
    pub target: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct App {
    pub name: String,
    pub path: PathBuf,
}

pub fn application_roots(home: &Path) -> Vec<PathBuf> {
    vec![
        PathBuf::from("/Applications"),
        PathBuf::from("/System/Applications"),
        PathBuf::from("/System/Library/CoreServices/Finder.app"),
        home.join("Applications"),
    ]
}

/// Application bundles in the roots and one folder below them, such as Utilities.
pub fn scan_apps(roots: &[PathBuf]) -> Vec<App> {
    fn visit(path: &Path, depth: usize, apps: &mut Vec<App>) {
        if path.extension().is_some_and(|extension| extension == "app") {
            if let Some(name) = path.file_stem().and_then(|name| name.to_str()) {
                apps.push(App {
                    name: name.to_owned(),
                    path: path.to_owned(),
                });
            }
            return;
        }
        if depth == 0 {
            return;
        }
        let Ok(entries) = std::fs::read_dir(path) else {
            return;
        };
        for entry in entries.flatten() {
            if !entry.file_name().to_string_lossy().starts_with('.') {
                visit(&entry.path(), depth - 1, apps);
            }
        }
    }
    let mut apps = Vec::new();
    for root in roots {
        visit(root, 2, &mut apps);
    }
    apps.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.path.cmp(&b.path)));
    apps.dedup_by(|a, b| a.path == b.path);
    apps
}

/// Shown under the empty search field.
pub const TIPS: &str = "@m mail  ·  @chat messages  ·  @a apps  ·  @d documents  ·  = calculate  ·  ↑↓ move  ·  \
                        ⏎ open  ·  ⌥⏎ show in Finder  ·  esc close";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    All,
    Apps,
    Files,
    Mail,
    Slack,
    Teams,
    /// Slack and Teams together.
    Chat,
}

/// Splits a leading `@a`, `@app`, `@d` or `@doc` from the words to search for.
pub fn scoped(query: &str) -> (Scope, &str) {
    let query = query.trim();
    let (first, rest) = query.split_once(char::is_whitespace).unwrap_or((query, ""));
    match first.to_ascii_lowercase().as_str() {
        "@a" | "@app" => (Scope::Apps, rest.trim()),
        "@d" | "@doc" => (Scope::Files, rest.trim()),
        "@m" | "@mail" => (Scope::Mail, rest.trim()),
        "@slack" => (Scope::Slack, rest.trim()),
        "@teams" => (Scope::Teams, rest.trim()),
        "@chat" => (Scope::Chat, rest.trim()),
        _ => (Scope::All, query),
    }
}

/// The word to hand to Spotlight; the full query then ranks what it returns.
pub fn search_term(query: &str) -> Option<String> {
    let (scope, query) = scoped(query);
    if !matches!(scope, Scope::All | Scope::Files) {
        return None;
    }
    query
        .split(|c: char| c.is_whitespace() || c == '*')
        .max_by_key(|word| word.chars().count())
        .filter(|word| word.chars().count() >= 2)
        .map(str::to_owned)
}

/// Whether a Spotlight hit is a document the person would look for. Synced cloud
/// folders live under Library, so they are the one exception there.
pub fn is_user_file(path: &Path, home: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(home) else {
        return false;
    };
    let relative = relative
        .strip_prefix("Library/CloudStorage")
        .unwrap_or(relative);
    path.extension().is_none_or(|extension| extension != "app")
        && relative.components().all(|part| {
            let part = part.as_os_str().to_string_lossy();
            !part.starts_with('.') && part != "Library" && !part.ends_with(".app")
        })
}

/// `messages` holds what was already found for a mail or messaging query.
pub fn results(query: &str, apps: &[App], files: &[PathBuf], messages: &[Item]) -> Vec<Item> {
    let (scope, query) = scoped(query);
    if matches!(
        scope,
        Scope::Mail | Scope::Slack | Scope::Teams | Scope::Chat
    ) {
        return messages.iter().take(MAX_RESULTS).cloned().collect();
    }
    if query.is_empty() {
        if scope == Scope::Apps {
            return apps.iter().take(MAX_RESULTS).map(app_item).collect();
        }
        // `files` are then the recently used ones, newest first.
        return files
            .iter()
            .take(MAX_RESULTS)
            .filter_map(|path| Some(file_item(path.file_name()?.to_str()?, path)))
            .collect();
    }
    let mut items = Vec::new();
    if scope == Scope::All
        && let Some(answer) = calculator::calculate(query)
    {
        items.push(match answer {
            Ok(value) => Item {
                kind: Kind::Answer,
                title: value.clone(),
                subtitle: "Return copies the result".into(),
                target: value,
            },
            Err(error) => Item {
                kind: Kind::Answer,
                title: error.into(),
                subtitle: "Calculator".into(),
                target: String::new(),
            },
        });
    }
    let mut matched: Vec<(Rank, &App)> = apps
        .iter()
        .filter(|_| scope != Scope::Files)
        .filter_map(|app| Some((matching::score(query, &app.name, true)?, app)))
        .collect();
    matched.sort_by(|(a, left), (b, right)| a.cmp(b).then_with(|| left.name.cmp(&right.name)));
    let most = if scope == Scope::Apps {
        MAX_RESULTS
    } else {
        MAX_APPS
    };
    items.extend(matched.into_iter().take(most).map(|(_, app)| app_item(app)));

    let mut matched: Vec<(Rank, &str, &PathBuf)> = files
        .iter()
        .filter(|_| scope != Scope::Apps)
        .filter_map(|path| {
            let name = path.file_name()?.to_str()?;
            Some((matching::score(query, name, false)?, name, path))
        })
        .collect();
    matched.sort();
    let room = MAX_RESULTS.saturating_sub(items.len());
    items.extend(
        matched
            .into_iter()
            .take(room)
            .map(|(_, name, path)| file_item(name, path)),
    );
    items
}

fn app_item(app: &App) -> Item {
    Item {
        kind: Kind::App,
        title: app.name.clone(),
        subtitle: "Application".into(),
        target: app.path.to_string_lossy().into_owned(),
    }
}

fn file_item(name: &str, path: &Path) -> Item {
    Item {
        kind: Kind::File,
        title: name.to_owned(),
        subtitle: path
            .parent()
            .map(|parent| parent.to_string_lossy().into_owned())
            .unwrap_or_default(),
        target: path.to_string_lossy().into_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(name: &str) -> App {
        App {
            name: name.into(),
            path: format!("/Applications/{name}.app").into(),
        }
    }

    #[test]
    fn applications_come_first_and_leave_room_for_files() {
        let apps: Vec<_> = (0..9).map(|n| app(&format!("Note {n}"))).collect();
        let files: Vec<_> = (0..9)
            .map(|n| PathBuf::from(format!("/Users/me/note-{n}.txt")))
            .collect();
        let items = results("note", &apps, &files, &[]);
        assert_eq!(items.len(), MAX_RESULTS);
        let kinds: Vec<_> = items.iter().map(|item| item.kind).collect();
        assert_eq!(
            kinds,
            [[Kind::App; 5].as_slice(), &[Kind::File; 3]].concat()
        );
        let recent = results("  ", &apps, &files, &[]);
        assert_eq!(recent.len(), MAX_RESULTS);
        assert!(recent.iter().all(|item| item.kind == Kind::File));
        assert!(results("", &apps, &[], &[]).is_empty());
    }

    #[test]
    fn matching_ignores_accents_and_files_need_the_whole_query() {
        let apps = [app("Música"), app("Safari")];
        let files = [
            PathBuf::from("/Users/me/Envío Núñez.pdf"),
            PathBuf::from("/Users/me/other.pdf"),
        ];
        assert_eq!(results("musica", &apps, &files, &[])[0].title, "Música");
        let found = results("envio nunez", &apps, &files, &[]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].subtitle, "/Users/me");
    }

    #[test]
    fn scopes_limit_the_results() {
        let apps = [app("Notes")];
        let files = [PathBuf::from("/Users/me/notes.txt")];
        let kinds = |query| {
            results(query, &apps, &files, &[])
                .iter()
                .map(|item| item.kind)
                .collect::<Vec<_>>()
        };
        assert_eq!(kinds("@a notes"), [Kind::App]);
        assert_eq!(kinds("@doc notes"), [Kind::File]);
        assert_eq!(kinds("@a"), [Kind::App]);
        assert_eq!(kinds("@d"), [Kind::File]);
        assert_eq!(search_term("@d report"), Some("report".into()));
        assert_eq!(search_term("@a report"), None);
        assert_eq!(scoped("@domain x"), (Scope::All, "@domain x"));
        let mail = [Item {
            kind: Kind::Mail,
            title: "Invoice".into(),
            subtitle: String::new(),
            target: String::new(),
        }];
        assert_eq!(results("@m notes", &apps, &files, &mail), mail);
        assert!(
            results("notes", &apps, &files, &mail)
                .iter()
                .all(|item| item.kind != Kind::Mail)
        );
        assert_eq!(search_term("@m report"), None);
        assert_eq!(search_term("@chat report"), None);
        assert_eq!(scoped("@teams hi"), (Scope::Teams, "hi"));
    }

    #[test]
    fn sums_are_answered_before_anything_else() {
        let items = results("2+3*4", &[], &[], &[]);
        assert_eq!(
            (items[0].kind, items[0].target.as_str()),
            (Kind::Answer, "14")
        );
    }

    #[test]
    fn spotlight_gets_the_longest_word_and_hidden_files_are_left_out() {
        assert_eq!(search_term("*.pdf"), Some(".pdf".into()));
        assert_eq!(search_term("draft of minutes"), Some("minutes".into()));
        assert_eq!(search_term("a"), None);
        let home = Path::new("/Users/me");
        assert!(is_user_file(Path::new("/Users/me/Documents/a.txt"), home));
        assert!(is_user_file(
            Path::new("/Users/me/Library/CloudStorage/OneDrive/a.txt"),
            home
        ));
        for path in [
            "/Users/me/Library/a.txt",
            "/Users/me/.ssh/key",
            "/Users/me/Applications/Tool.app",
            "/Users/me/Tool.app/Contents/Info.plist",
            "/etc/hosts",
        ] {
            assert!(!is_user_file(Path::new(path), home), "{path}");
        }
    }

    #[test]
    fn scanning_finds_bundles_one_folder_down_without_entering_them() {
        let root = std::env::temp_dir().join(format!("indexer-apps-{}", std::process::id()));
        for folder in ["Zed.app/Inner.app", "Utilities/Terminal.app", ".Hidden.app"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        let names: Vec<_> = scan_apps(std::slice::from_ref(&root))
            .into_iter()
            .map(|app| app.name)
            .collect();
        assert_eq!(names, ["Terminal", "Zed"]);
        std::fs::remove_dir_all(root).unwrap();
    }
}
