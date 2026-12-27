//! The settings window: one tab per page of the Windows settings that applies here.

use super::{Controller, rect, window};
use crate::{
    config::{self, APP_SLOTS, Config, LAYOUTS, Theme},
    folders,
    hints::Rect,
};
use objc2::{MainThreadMarker, MainThreadOnly, rc::Retained, runtime::Sel, sel};
use objc2_app_kit::{
    NSBezelStyle, NSButton, NSColor, NSControlStateValueOff, NSControlStateValueOn, NSFont,
    NSModalResponseOK, NSOpenPanel, NSPanel, NSPopUpButton, NSSavePanel, NSTabView, NSTabViewItem,
    NSTextField, NSView, NSWindowStyleMask, NSWorkspace,
};
use objc2_foundation::{NSArray, NSString, NSURL};
use std::path::PathBuf;

const WIDTH: f64 = 760.0;
const HEIGHT: f64 = 500.0;
/// The area of a tab, inside the window.
const PAGE_WIDTH: f64 = 720.0;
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
    gmail: Retained<NSButton>,
    gmail_status: Retained<NSTextField>,
    cloud: Vec<(String, Retained<NSButton>)>,
    cloud_status: Retained<NSTextField>,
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
        let gmail = checkbox(mtm, &email, "Index Gmail messages", 350.0);
        let gmail_status = live_text(mtm, &email, Rect::new(20.0, 270.0, PAGE_WIDTH - 40.0, 70.0));
        for (title, action, x, width) in [
            ("Sign in with Google…", sel!(connectGmail:), 16.0, 180.0),
            ("Sync now", sel!(syncGmail:), 200.0, 110.0),
            ("Disconnect", sel!(disconnectGmail:), 314.0, 110.0),
        ] {
            let frame = Rect::new(x, 228.0, width, 30.0);
            button(mtm, &email, controller, title, action, frame);
        }
        note(
            mtm,
            &email,
            &format!(
                "Signing in first asks for a file, not an app: the OAuth client JSON of a \
                 Google \"Desktop app\", the same one the Windows app uses. Then your browser \
                 opens. Access is read-only and the sign-in is kept in your Keychain. Search \
                 with @m.\n\nYour default mail app is {}. For now, results open in Gmail in \
                 your browser.\n\nSaving with indexing off deletes the local mail index.\n\n\
                 Microsoft mail, Slack and Teams are not built for macOS yet.",
                default_mail_app()
            ),
            40.0,
            170.0,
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
        note(mtm, &about, information, 220.0, 150.0);
        let indexed = NSTextField::wrappingLabelWithString(&NSString::from_str(""), mtm);
        indexed.setFrame(rect(Rect::new(20.0, 12.0, PAGE_WIDTH - 40.0, 200.0)));
        indexed.setFont(Some(&NSFont::systemFontOfSize(12.0)));
        about.addSubview(&indexed);

        let status = NSTextField::wrappingLabelWithString(&NSString::from_str(""), mtm);
        status.setFrame(rect(Rect::new(20.0, 10.0, 400.0, 36.0)));
        status.setTextColor(Some(&NSColor::secondaryLabelColor()));
        content.addSubview(&status);
        for (title, action, key, x) in [
            ("Cancel", sel!(cancelSettings:), "\u{1b}", 432.0),
            ("Save", sel!(saveSettings:), "\r", 530.0),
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
            gmail,
            gmail_status,
            cloud,
            cloud_status,
        };
        settings.fill(config);
        settings
    }

    pub fn show_gmail(&self, status: &str) {
        set_text(&self.gmail_status, status);
    }

    pub fn show_cloud(&self, summary: &[String]) {
        set_text(&self.cloud_status, &summary.join("\n"));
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
        set_checked(&self.gmail, config.gmail);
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
        config.gmail = checked(&self.gmail);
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

    pub fn index_gmail(&self) {
        set_checked(&self.gmail, true);
    }
}

fn default_mail_app() -> String {
    NSURL::URLWithString(&NSString::from_str("mailto:"))
        .and_then(|url| NSWorkspace::sharedWorkspace().URLForApplicationToOpenURL(&url))
        .and_then(|url| url.path())
        .and_then(|path| {
            let name = PathBuf::from(path.to_string());
            name.file_stem()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| "none found".into())
}
