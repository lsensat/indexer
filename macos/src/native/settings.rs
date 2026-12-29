//! The settings window: one tab per page of the Windows settings that applies here.

use super::{Controller, chat, mail::Provider, rect, window};
use crate::{
    config::{self, APP_SLOTS, Config, LAYOUTS, Theme},
    folders,
    hints::Rect,
    mail_apps::{self, MailApp},
};
use indexer_core::chat::Kind;
use objc2::{MainThreadMarker, MainThreadOnly, rc::Retained, runtime::Sel, sel};
use objc2_app_kit::{
    NSBezelStyle, NSButton, NSColor, NSControlStateValueOff, NSControlStateValueOn, NSFont,
    NSModalResponseOK, NSOpenPanel, NSPanel, NSPopUpButton, NSSavePanel, NSTabView, NSTabViewItem,
    NSTextField, NSView, NSWindowStyleMask, NSWorkspace,
};
use objc2_foundation::{NSArray, NSObjectProtocol, NSString, NSURL};
use std::path::PathBuf;

const WIDTH: f64 = 860.0;
const HEIGHT: f64 = 500.0;
/// The area of a tab, inside the window.
const PAGE_WIDTH: f64 = 820.0;
const PAGE_HEIGHT: f64 = 390.0;
const APPEARANCE: [(&str, &str); 4] = [
    ("hint_background", "Hint background"),
    ("hint_text", "Hint text color"),
    ("hint_size", "Hint size (12–22)"),
    ("dim_percent", "Overlay dimming (%)"),
];

pub struct Settings {
    pub window: Retained<NSPanel>,
    pub tabs: Retained<NSTabView>,
    activation: Retained<NSTextField>,
    launcher: Retained<NSTextField>,
    refresh: Retained<NSTextField>,
    alphabet: Retained<NSTextField>,
    theme: Retained<NSPopUpButton>,
    appearance: Vec<Retained<NSTextField>>,
    recent_days: Retained<NSTextField>,
    apps: Vec<Retained<NSTextField>>,
    status: Retained<NSTextField>,
    indexed: Retained<NSTextField>,
    mail_app: Retained<NSPopUpButton>,
    /// The app behind each entry of the list; the first is the web.
    mail_paths: Vec<String>,
    mail_note: Retained<NSTextField>,
    sources: Vec<SourceRow>,
    gmail: Retained<NSButton>,
    gmail_status: Retained<NSTextField>,
    microsoft: Retained<NSButton>,
    microsoft_client: Retained<NSTextField>,
    microsoft_status: Retained<NSTextField>,
    tenant: Retained<NSTextField>,
    chats: Vec<ChatControls>,
    cloud: Vec<(String, Retained<NSButton>)>,
    cloud_status: Retained<NSTextField>,
}

/// What the Information page shows about one indexed source.
pub struct SourceInfo {
    pub items: String,
    pub disk: String,
    pub synced: String,
}

/// The controls of one messaging service.
struct ChatControls {
    enabled: Retained<NSButton>,
    client: Retained<NSTextField>,
    status: Retained<NSTextField>,
}

fn entry(mtm: MainThreadMarker, page: &NSView, y: f64, value: &str) -> Retained<NSTextField> {
    let field = NSTextField::textFieldWithString(&NSString::from_str(""), mtm);
    field.setFrame(rect(Rect::new(188.0, y, 330.0, 24.0)));
    field.setUsesSingleLineMode(true);
    set_text(&field, value);
    page.addSubview(&field);
    field
}

struct SourceRow {
    cells: [Retained<NSTextField>; 3],
}

fn cell(mtm: MainThreadMarker, page: &NSView, x: f64, y: f64, width: f64) -> Retained<NSTextField> {
    let cell = NSTextField::labelWithString(&NSString::from_str("—"), mtm);
    cell.setFrame(rect(Rect::new(x, y, width, 20.0)));
    page.addSubview(&cell);
    cell
}

fn text(field: &NSTextField) -> String {
    field.stringValue().to_string()
}

fn set_text(field: &NSTextField, value: &str) {
    field.setStringValue(&NSString::from_str(value));
}

fn label(mtm: MainThreadMarker, page: &NSView, value: &str, x: f64, y: f64, width: f64) {
    let label = NSTextField::labelWithString(&NSString::from_str(value), mtm);
    label.setFrame(rect(Rect::new(x, y, width, 20.0)));
    page.addSubview(&label);
}

fn note(mtm: MainThreadMarker, page: &NSView, value: &str, y: f64, height: f64) {
    let label = NSTextField::wrappingLabelWithString(&NSString::from_str(value), mtm);
    label.setFrame(rect(Rect::new(20.0, y, PAGE_WIDTH - 40.0, height)));
    label.setTextColor(Some(&NSColor::secondaryLabelColor()));
    label.setFont(Some(&NSFont::systemFontOfSize(11.0)));
    page.addSubview(&label);
}

/// A labelled text field on its own row.
fn field(
    mtm: MainThreadMarker,
    page: &NSView,
    title: &str,
    y: f64,
    width: f64,
) -> Retained<NSTextField> {
    label(mtm, page, title, 20.0, y + 3.0, 160.0);
    let field = NSTextField::textFieldWithString(&NSString::from_str(""), mtm);
    field.setFrame(rect(Rect::new(190.0, y, width, 24.0)));
    field.setUsesSingleLineMode(true);
    page.addSubview(&field);
    field
}

fn button(
    mtm: MainThreadMarker,
    page: &NSView,
    controller: &Controller,
    title: &str,
    action: Sel,
    frame: Rect,
) -> Retained<NSButton> {
    let button = unsafe {
        NSButton::buttonWithTitle_target_action(
            &NSString::from_str(title),
            Some(controller),
            Some(action),
            mtm,
        )
    };
    button.setBezelStyle(NSBezelStyle::Push);
    button.setFrame(rect(frame));
    page.addSubview(&button);
    button
}

fn checkbox(mtm: MainThreadMarker, page: &NSView, title: &str, y: f64) -> Retained<NSButton> {
    let button = unsafe {
        NSButton::checkboxWithTitle_target_action(&NSString::from_str(title), None, None, mtm)
    };
    button.setFrame(rect(Rect::new(20.0, y, PAGE_WIDTH - 40.0, 22.0)));
    page.addSubview(&button);
    button
}

fn checked(button: &NSButton) -> bool {
    button.state() == NSControlStateValueOn
}

fn set_checked(button: &NSButton, value: bool) {
    button.setState(if value {
        NSControlStateValueOn
    } else {
        NSControlStateValueOff
    });
}

/// Wrapping text that changes while the window is open.
fn live_text(mtm: MainThreadMarker, page: &NSView, frame: Rect) -> Retained<NSTextField> {
    let label = NSTextField::wrappingLabelWithString(&NSString::from_str(""), mtm);
    label.setFrame(rect(frame));
    label.setFont(Some(&NSFont::systemFontOfSize(12.0)));
    page.addSubview(&label);
    label
}

fn page(mtm: MainThreadMarker, tabs: &NSTabView, title: &str) -> Retained<NSView> {
    let view = NSView::initWithFrame(
        NSView::alloc(mtm),
        rect(Rect::new(0.0, 0.0, PAGE_WIDTH, PAGE_HEIGHT)),
    );
    let item = NSTabViewItem::new();
    item.setLabel(&NSString::from_str(title));
    item.setView(Some(&view));
    tabs.addTabViewItem(&item);
    view
}

impl Settings {
    pub fn new(
        mtm: MainThreadMarker,
        controller: &Controller,
        config: &Config,
        information: &str,
    ) -> Self {
        let panel = window(
            mtm,
            Rect::new(0.0, 0.0, WIDTH, HEIGHT),
            NSWindowStyleMask::Titled,
        );
        panel.setTitle(&NSString::from_str("Indexer Settings"));
        // Panels hide while their app is inactive, which a menu bar app often is. It
        // stays at the normal level so that the sign-in browser can cover it.
        panel.setHidesOnDeactivate(false);
        let content = panel.contentView().expect("a window has a content view");
        let tabs = NSTabView::initWithFrame(
            NSTabView::alloc(mtm),
            rect(Rect::new(10.0, 56.0, WIDTH - 20.0, HEIGHT - 66.0)),
        );
        content.addSubview(&tabs);

        let keyboard = page(mtm, &tabs, "Keyboard");
        let activation = field(mtm, &keyboard, "Activate hints", 340.0, 390.0);
        let launcher = field(mtm, &keyboard, "Open launcher", 302.0, 390.0);
        let refresh = field(mtm, &keyboard, "Refresh hints", 264.0, 390.0);
        let alphabet = field(mtm, &keyboard, "Hint letters", 226.0, 390.0);
        note(
            mtm,
            &keyboard,
            "Write shortcuts like Control+Shift+Space or Option+Space. Refresh can be F1–F12 \
             alone. Hint letters need at least six different letters.",
            176.0,
            34.0,
        );
        label(mtm, &keyboard, "Key layout", 20.0, 139.0, 160.0);
        for (index, (name, _)) in LAYOUTS.iter().enumerate() {
            let frame = Rect::new(186.0 + 104.0 * index as f64, 134.0, 100.0, 30.0);
            let preset = button(mtm, &keyboard, controller, name, sel!(useLayout:), frame);
            preset.setTag(index as isize);
        }
        note(
            mtm,
            &keyboard,
            "A layout puts its home row first in the hint letters.",
            108.0,
            18.0,
        );

        let look = page(mtm, &tabs, "Appearance");
        label(mtm, &look, "Theme", 20.0, 343.0, 160.0);
        let theme = NSPopUpButton::initWithFrame_pullsDown(
            NSPopUpButton::alloc(mtm),
            rect(Rect::new(188.0, 338.0, 180.0, 28.0)),
            false,
        );
        for name in ["Follow macOS", "Light", "Dark"] {
            theme.addItemWithTitle(&NSString::from_str(name));
        }
        look.addSubview(&theme);
        let appearance = APPEARANCE
            .iter()
            .enumerate()
            .map(|(index, (_, title))| field(mtm, &look, title, 300.0 - 38.0 * index as f64, 120.0))
            .collect();
        note(mtm, &look, "Use hex colors such as #00D2FF.", 148.0, 18.0);

        let search = page(mtm, &tabs, "Search");
        let recent_days = field(mtm, &search, "Recent files (days)", 340.0, 80.0);
        note(
            mtm,
            &search,
            "An empty launcher lists files used in this many days, from 0 to 365. Use 0 to \
             hide them.\n\nApplications and files, including synced cloud folders, come from \
             Spotlight.",
            250.0,
            70.0,
        );

        let shortcuts = page(mtm, &tabs, "App shortcuts");
        let mut apps = Vec::new();
        for slot in 0..APP_SLOTS {
            let y = 352.0 - 32.0 * slot as f64;
            let key = config::slot_key(slot).to_string();
            label(mtm, &shortcuts, &key, 20.0, y + 3.0, 20.0);
            let entry = NSTextField::textFieldWithString(&NSString::from_str(""), mtm);
            entry.setFrame(rect(Rect::new(46.0, y, 430.0, 24.0)));
            entry.setUsesSingleLineMode(true);
            shortcuts.addSubview(&entry);
            let frame = Rect::new(484.0, y - 3.0, 100.0, 30.0);
            let choose = button(
                mtm,
                &shortcuts,
                controller,
                "Choose…",
                sel!(chooseApp:),
                frame,
            );
            choose.setTag(slot as isize);
            apps.push(entry);
        }
        note(
            mtm,
            &shortcuts,
            "Press the number while hints show. Choose an application or paste a web address.",
            22.0,
            18.0,
        );

        let folders_page = page(mtm, &tabs, "Cloud folders");
        note(
            mtm,
            &folders_page,
            "Indexer reads the file and folder names of the ticked folders, so they can be \
             searched even when they are not downloaded. Save to apply.",
            340.0,
            34.0,
        );
        let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
        let mut roots = folders::cloud_roots(&home);
        // A chosen folder stays listed while its service is not running.
        for chosen in &config.cloud_folders {
            let chosen = PathBuf::from(chosen);
            if !roots.contains(&chosen) {
                roots.push(chosen);
            }
        }
        let cloud: Vec<_> = roots
            .iter()
            .take(7)
            .enumerate()
            .map(|(index, root)| {
                let y = 306.0 - 28.0 * index as f64;
                let button = checkbox(mtm, &folders_page, &folders::label(root), y);
                (root.to_string_lossy().into_owned(), button)
            })
            .collect();
        if cloud.is_empty() {
            note(
                mtm,
                &folders_page,
                "No synced folders were found. Install Google Drive, OneDrive or Dropbox, or \
                 turn on iCloud Drive.",
                290.0,
                34.0,
            );
        }
        let cloud_status = live_text(
            mtm,
            &folders_page,
            Rect::new(20.0, 12.0, PAGE_WIDTH - 40.0, 100.0),
        );

        let email = page(mtm, &tabs, "Email");
        label(mtm, &email, "Open results in", 20.0, 364.0, 160.0);
        let mail_app = NSPopUpButton::initWithFrame_pullsDown(
            NSPopUpButton::alloc(mtm),
            rect(Rect::new(188.0, 359.0, 300.0, 28.0)),
            false,
        );
        let installed = installed_mail_apps();
        let mut choices = installed.clone();
        // A chosen app stays listed even if macOS no longer reports it.
        if !config.mail_app.is_empty() && !choices.iter().any(|app| app.path == config.mail_app) {
            choices.push(MailApp::at(&config.mail_app));
        }
        mail_app.addItemWithTitle(&NSString::from_str("Web browser"));
        let mut mail_paths = vec![String::new()];
        for app in choices {
            mail_app.addItemWithTitle(&NSString::from_str(&app.name));
            mail_paths.push(app.path);
        }
        unsafe {
            mail_app.setTarget(Some(controller));
            mail_app.setAction(Some(sel!(mailAppChanged:)));
        }
        email.addSubview(&mail_app);
        let detected: Vec<_> = installed
            .iter()
            .filter(|app| app.known())
            .map(|app| app.name.as_str())
            .collect();
        let detected = if detected.is_empty() {
            "No mail app was recognised.".to_owned()
        } else {
            format!("Detected: {}", detected.join(" · "))
        };
        note(mtm, &email, &detected, 338.0, 18.0);
        let mail_note = live_text(mtm, &email, Rect::new(20.0, 302.0, PAGE_WIDTH - 40.0, 34.0));

        let gmail = checkbox(mtm, &email, "Index Gmail messages", 272.0);
        let gmail_status = live_text(mtm, &email, Rect::new(20.0, 222.0, PAGE_WIDTH - 40.0, 48.0));
        let microsoft_buttons = 42.0;
        for (title, action, x, y, width) in [
            (
                "Sign in with Google…",
                sel!(connectGmail:),
                16.0,
                188.0,
                180.0,
            ),
            ("Sync now", sel!(syncGmail:), 200.0, 188.0, 110.0),
            ("Disconnect", sel!(disconnectGmail:), 314.0, 188.0, 110.0),
            (
                "Sign in with Microsoft…",
                sel!(connectMicrosoft:),
                16.0,
                microsoft_buttons,
                180.0,
            ),
            (
                "Sync now",
                sel!(syncMicrosoft:),
                200.0,
                microsoft_buttons,
                110.0,
            ),
            (
                "Disconnect",
                sel!(disconnectMicrosoft:),
                314.0,
                microsoft_buttons,
                110.0,
            ),
        ] {
            let frame = Rect::new(x, y, width, 30.0);
            button(mtm, &email, controller, title, action, frame);
        }
        let microsoft = checkbox(mtm, &email, "Index Microsoft (Outlook) messages", 156.0);
        let ask_microsoft = indexer_core::builtin::microsoft().is_none();
        if ask_microsoft {
            label(mtm, &email, "Application (client) ID", 20.0, 129.0, 160.0);
        }
        let microsoft_client = NSTextField::textFieldWithString(&NSString::from_str(""), mtm);
        microsoft_client.setFrame(rect(Rect::new(188.0, 126.0, 330.0, 24.0)));
        microsoft_client.setUsesSingleLineMode(true);
        set_text(&microsoft_client, &super::microsoft::client_id());
        microsoft_client.setHidden(!ask_microsoft);
        email.addSubview(&microsoft_client);
        let microsoft_status =
            live_text(mtm, &email, Rect::new(20.0, 76.0, PAGE_WIDTH - 40.0, 46.0));
        note(
            mtm,
            &email,
            if indexer_core::builtin::google().is_some() && !ask_microsoft {
                "Signing in opens your browser. Access is read-only and sign-ins are kept in \
                 your Keychain. Search with @m. Saving with indexing off deletes that index."
            } else {
                "This build lacks its own sign-in registration, so Google asks for your OAuth \
                 client JSON file and Microsoft for your Entra app's ID. Access is read-only. \
                 Search with @m. Saving with indexing off deletes that local index."
            },
            6.0,
            30.0,
        );

        let messaging = page(mtm, &tabs, "Messaging");
        let mut chats = Vec::new();
        let mut tenant = None;
        // Each block is laid out down from its checkbox.
        for (index, (kind, top)) in [(Kind::Slack, 362.0), (Kind::Teams, 208.0)]
            .into_iter()
            .enumerate()
        {
            let title = format!("Index {} messages", kind.label());
            let enabled = checkbox(mtm, &messaging, &title, top);
            let what = match kind {
                Kind::Slack => "Slack app Client ID",
                Kind::Teams => "Application (client) ID",
            };
            let ask = !chat::built_in(kind);
            if ask {
                label(mtm, &messaging, what, 20.0, top - 27.0, 160.0);
            }
            let typed = if ask {
                chat::client_id(kind)
            } else {
                String::new()
            };
            let client = entry(mtm, &messaging, top - 30.0, &typed);
            client.setHidden(!ask);
            let mut next = top - 30.0;
            if kind == Kind::Teams {
                if ask {
                    label(
                        mtm,
                        &messaging,
                        "Tenant ID (optional)",
                        20.0,
                        next - 27.0,
                        160.0,
                    );
                }
                let typed = if ask {
                    chat::teams_tenant()
                } else {
                    String::new()
                };
                let field = entry(mtm, &messaging, next - 30.0, &typed);
                field.setHidden(!ask);
                tenant = Some(field);
                next -= 30.0;
            }
            let frame = Rect::new(20.0, next - 54.0, PAGE_WIDTH - 40.0, 48.0);
            let status = live_text(mtm, &messaging, frame);
            for (title, action, x, width) in [
                ("Connect", sel!(connectChat:), 16.0, 130.0),
                ("Sync now", sel!(syncChat:), 150.0, 110.0),
                ("Disconnect", sel!(disconnectChat:), 264.0, 110.0),
            ] {
                let frame = Rect::new(x, next - 88.0, width, 30.0);
                let button = button(mtm, &messaging, controller, title, action, frame);
                button.setTag(index as isize);
            }
            chats.push(ChatControls {
                enabled,
                client,
                status,
            });
        }
        note(
            mtm,
            &messaging,
            "Both need an app approved by your workspace or organization. Slack's redirect \
             URL is http://localhost:48271/oauth and Teams' is http://localhost/oauth. Search \
             with @slack, @teams or @chat. Turning indexing off and saving deletes that index.",
            4.0,
            34.0,
        );

        let profiles = page(mtm, &tabs, "Profiles");
        note(
            mtm,
            &profiles,
            "Save or load your shortcuts and preferences as a file. Save to apply an imported \
             file or the defaults.",
            330.0,
            36.0,
        );
        for (title, action, x) in [
            ("Import…", sel!(importSettings:), 16.0),
            ("Export…", sel!(exportSettings:), 150.0),
            ("Restore defaults", sel!(restoreDefaults:), 284.0),
        ] {
            let frame = Rect::new(x, 290.0, 130.0, 30.0);
            button(mtm, &profiles, controller, title, action, frame);
        }

        let about = page(mtm, &tabs, "Information");
        note(mtm, &about, information, 300.0, 76.0);
        for (title, x) in [
            ("Indexed items", 190.0),
            ("Disk use", 330.0),
            ("Last sync", 430.0),
        ] {
            label(mtm, &about, title, x, 262.0, 130.0);
        }
        let mut sources = Vec::new();
        for (index, name) in ["Cloud folders", "Gmail", "Microsoft mail", "Slack", "Teams"]
            .into_iter()
            .enumerate()
        {
            let y = 232.0 - 28.0 * index as f64;
            label(mtm, &about, name, 20.0, y, 160.0);
            let cells = [
                cell(mtm, &about, 190.0, y, 130.0),
                cell(mtm, &about, 330.0, y, 90.0),
                cell(mtm, &about, 430.0, y, 160.0),
            ];
            let frame = Rect::new(600.0, y - 5.0, 100.0, 30.0);
            let sync = button(
                mtm,
                &about,
                controller,
                "Sync now",
                sel!(syncSource:),
                frame,
            );
            sync.setTag(index as isize);
            sources.push(SourceRow { cells });
        }
        for (index, name) in ["Other app data", "Total on disk"].into_iter().enumerate() {
            let y = 92.0 - 22.0 * index as f64;
            label(mtm, &about, name, 20.0, y, 160.0);
            let cells = [
                cell(mtm, &about, 190.0, y, 130.0),
                cell(mtm, &about, 330.0, y, 90.0),
                cell(mtm, &about, 430.0, y, 160.0),
            ];
            cells[0].setHidden(true);
            cells[2].setHidden(true);
            sources.push(SourceRow { cells });
        }
        let indexed = live_text(mtm, &about, Rect::new(20.0, 2.0, PAGE_WIDTH - 40.0, 62.0));

        let status = NSTextField::wrappingLabelWithString(&NSString::from_str(""), mtm);
        status.setFrame(rect(Rect::new(20.0, 10.0, 400.0, 36.0)));
        status.setTextColor(Some(&NSColor::secondaryLabelColor()));
        content.addSubview(&status);
        for (title, action, key, x) in [
            ("Cancel", sel!(cancelSettings:), "\u{1b}", WIDTH - 208.0),
            ("Save", sel!(saveSettings:), "\r", WIDTH - 110.0),
        ] {
            let frame = Rect::new(x, 14.0, 90.0, 30.0);
            let button = button(mtm, &content, controller, title, action, frame);
            button.setKeyEquivalent(&NSString::from_str(key));
        }

        let settings = Self {
            window: panel,
            tabs,
            activation,
            launcher,
            refresh,
            alphabet,
            theme,
            appearance,
            recent_days,
            apps,
            status,
            indexed,
            mail_app,
            mail_paths,
            mail_note,
            sources,
            gmail,
            gmail_status,
            microsoft,
            microsoft_client,
            microsoft_status,
            chats,
            tenant: tenant.expect("the Teams block has a tenant field"),
            cloud,
            cloud_status,
        };
        settings.fill(config);
        settings
    }

    pub fn show_mail(&self, provider: Provider, status: &str) {
        set_text(
            match provider {
                Provider::Gmail => &self.gmail_status,
                Provider::Microsoft => &self.microsoft_status,
            },
            status,
        );
    }

    pub fn microsoft_client_id(&self) -> String {
        text(&self.microsoft_client)
    }

    pub fn show_chat(&self, kind: Kind, status: &str) {
        set_text(&self.chats[kind as usize].status, status);
    }

    /// The client and tenant identifiers typed for a service.
    pub fn chat_ids(&self, kind: Kind) -> (String, String) {
        let tenant = match kind {
            Kind::Slack => String::new(),
            Kind::Teams => text(&self.tenant),
        };
        (text(&self.chats[kind as usize].client), tenant)
    }

    pub fn index_chat(&self, kind: Kind) {
        set_checked(&self.chats[kind as usize].enabled, true);
    }

    pub fn show_cloud(&self, summary: &[String]) {
        set_text(&self.cloud_status, &summary.join("\n"));
    }

    /// Rows are cloud folders, Gmail, Microsoft mail, Slack, Teams, other app data and
    /// the total.
    pub fn show_sources(&self, sources: &[SourceInfo]) {
        for (row, info) in self.sources.iter().zip(sources) {
            for (cell, value) in row
                .cells
                .iter()
                .zip([&info.items, &info.disk, &info.synced])
            {
                set_text(cell, value);
            }
        }
    }

    fn chosen_mail_app(&self) -> &str {
        usize::try_from(self.mail_app.indexOfSelectedItem())
            .ok()
            .and_then(|index| self.mail_paths.get(index))
            .map_or("", String::as_str)
    }

    pub fn describe_mail_app(&self) {
        set_text(&self.mail_note, &mail_apps::explain(self.chosen_mail_app()));
    }

    pub fn show_indexed(&self, report: &str) {
        set_text(&self.indexed, report);
    }

    fn fill(&self, config: &Config) {
        set_text(&self.activation, &config.activation.to_string());
        set_text(&self.launcher, &config.launcher.to_string());
        set_text(&self.refresh, &config.refresh.to_string());
        set_text(&self.alphabet, &config.alphabet);
        let theme = Theme::ALL.iter().position(|&theme| theme == config.theme);
        self.theme.selectItemAtIndex(theme.unwrap_or(0) as isize);
        let values = [
            config.hint_background.clone(),
            config.hint_text.clone(),
            config.hint_size.to_string(),
            config.dim_percent.to_string(),
        ];
        for (field, value) in self.appearance.iter().zip(values) {
            set_text(field, &value);
        }
        set_text(&self.recent_days, &config.recent_days.to_string());
        let chosen = self
            .mail_paths
            .iter()
            .position(|path| *path == config.mail_app);
        self.mail_app
            .selectItemAtIndex(chosen.unwrap_or(0) as isize);
        self.describe_mail_app();
        set_checked(&self.gmail, config.gmail);
        set_checked(&self.microsoft, config.microsoft);
        for (controls, on) in self.chats.iter().zip([config.slack, config.teams]) {
            set_checked(&controls.enabled, on);
        }
        for (folder, button) in &self.cloud {
            set_checked(button, config.cloud_folders.contains(folder));
        }
        for (field, value) in self.apps.iter().zip(&config.apps) {
            set_text(field, value);
        }
    }

    fn read(&self) -> Result<Config, String> {
        let mut config = Config::from_fields(
            &text(&self.activation),
            &text(&self.launcher),
            &text(&self.refresh),
            &text(&self.alphabet),
        )?;
        let theme = usize::try_from(self.theme.indexOfSelectedItem()).unwrap_or(0);
        config.theme = Theme::ALL.get(theme).copied().unwrap_or_default();
        for (field, (name, _)) in self.appearance.iter().zip(APPEARANCE) {
            config.set(name, &text(field))?;
        }
        config.set("recent_days", &text(&self.recent_days))?;
        config.set("mail_app", self.chosen_mail_app())?;
        config.gmail = checked(&self.gmail);
        config.microsoft = checked(&self.microsoft);
        config.slack = checked(&self.chats[Kind::Slack as usize].enabled);
        config.teams = checked(&self.chats[Kind::Teams as usize].enabled);
        for (folder, button) in &self.cloud {
            if checked(button) {
                config.set("cloud", folder)?;
            }
        }
        for (slot, field) in self.apps.iter().enumerate() {
            config.set(&format!("app_{}", config::slot_key(slot)), &text(field))?;
        }
        Ok(config)
    }

    pub fn say(&self, message: &str) {
        set_text(&self.status, message);
    }

    pub fn use_layout(&self, index: usize) {
        if let Some((_, letters)) = LAYOUTS.get(index) {
            set_text(&self.alphabet, letters);
            self.say("Layout selected. Save to apply.");
        }
    }

    pub fn choose_app(&self, mtm: MainThreadMarker, slot: usize) {
        let chooser = NSOpenPanel::openPanel(mtm);
        chooser.setCanChooseFiles(true);
        chooser.setCanChooseDirectories(false);
        chooser.setDirectoryURL(
            NSURL::URLWithString(&NSString::from_str("file:///Applications/")).as_deref(),
        );
        if chooser.runModal() == NSModalResponseOK
            && let Some(path) = chooser.URL().and_then(|url| url.path())
            && let Some(field) = self.apps.get(slot)
        {
            set_text(field, &path.to_string());
        }
    }

    pub fn import(&self, mtm: MainThreadMarker) {
        let chooser = NSOpenPanel::openPanel(mtm);
        if chooser.runModal() != NSModalResponseOK {
            return;
        }
        let Some(path) = chooser.URL().and_then(|url| url.path()) else {
            return;
        };
        let loaded = std::fs::read_to_string(path.to_string())
            .map_err(|error| error.to_string())
            .and_then(|text| Config::parse(&text));
        match loaded {
            Ok(config) => {
                self.fill(&config);
                self.say("Imported. Check App shortcuts, then Save to apply.");
            }
            Err(error) => self.say(&error),
        }
    }

    pub fn export(&self, mtm: MainThreadMarker) {
        let config = match self.read() {
            Ok(config) => config,
            Err(error) => return self.say(&error),
        };
        let chooser = NSSavePanel::savePanel(mtm);
        chooser.setNameFieldStringValue(&NSString::from_str("indexer-profile.conf"));
        if chooser.runModal() == NSModalResponseOK
            && let Some(path) = chooser.URL().and_then(|url| url.path())
        {
            match config::write(&config, &PathBuf::from(path.to_string())) {
                Ok(()) => self.say("Exported."),
                Err(error) => self.say(&error),
            }
        }
    }

    pub fn restore_defaults(&self) {
        self.fill(&Config::default());
        self.say("Defaults loaded. Save to apply.");
    }

    /// Puts the window on screen, whether or not macOS agreed to activate the app.
    pub fn present(&self) {
        self.window.center();
        self.window.makeKeyAndOrderFront(None);
        self.window.orderFrontRegardless();
        self.window.makeFirstResponder(Some(&self.activation));
    }

    pub fn is_open(&self) -> bool {
        self.window.isVisible()
    }

    pub fn close(&self) {
        self.window.orderOut(None);
    }

    /// Writes the form to disk, or says what is wrong with it.
    pub fn save(&self) -> Option<Config> {
        // Commit the active field editor before reading the form.
        self.window.makeFirstResponder(None);
        let saved = self
            .read()
            .and_then(|config| config::save(&config).map(|()| config));
        saved.map_err(|error| self.say(&error)).ok()
    }

    /// Asks for the file Google issues for an app registration, not for an application.
    #[allow(deprecated)] // The replacement needs another framework binding.
    pub fn choose_client_file(&self, mtm: MainThreadMarker) -> Option<PathBuf> {
        let chooser = NSOpenPanel::openPanel(mtm);
        chooser.setMessage(Some(&NSString::from_str(
            "Choose your Google OAuth client file (client_secret_….json), \
             downloaded from Google Cloud Console. It is not a mail app.",
        )));
        chooser.setPrompt(Some(&NSString::from_str("Use this file")));
        chooser.setAllowedFileTypes(Some(&NSArray::from_retained_slice(&[NSString::from_str(
            "json",
        )])));
        let home = std::env::var("HOME").unwrap_or_default();
        let downloads = NSString::from_str(&format!("{home}/Downloads"));
        chooser.setDirectoryURL(Some(&NSURL::fileURLWithPath(&downloads)));
        if chooser.runModal() != NSModalResponseOK {
            return None;
        }
        let path = chooser.URL().and_then(|url| url.path())?;
        Some(PathBuf::from(path.to_string()))
    }

    /// Ticks the box of a provider that is being signed in to.
    pub fn index_mail(&self, provider: Provider) {
        let button = match provider {
            Provider::Gmail => &self.gmail,
            Provider::Microsoft => &self.microsoft,
        };
        set_checked(button, true);
    }
}

/// The apps that say they can handle mail links.
fn installed_mail_apps() -> Vec<MailApp> {
    let Some(link) = NSURL::URLWithString(&NSString::from_str("mailto:")) else {
        return Vec::new();
    };
    let workspace = NSWorkspace::sharedWorkspace();
    let path = |url: Retained<NSURL>| url.path().map(|path| path.to_string());
    // Listing every handler arrived in macOS 12.
    if workspace.respondsToSelector(sel!(URLsForApplicationsToOpenURL:)) {
        let urls = workspace.URLsForApplicationsToOpenURL(&link);
        mail_apps::arrange(urls.iter().filter_map(path))
    } else {
        let default = workspace.URLForApplicationToOpenURL(&link);
        mail_apps::arrange(default.and_then(path))
    }
}
