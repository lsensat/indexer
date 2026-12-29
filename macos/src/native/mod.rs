//! The macOS app: state, commands and the object that receives AppKit callbacks.

mod ax;
mod chat;
mod counts;
mod hotkeys;
mod https;
mod input;
mod launcher_window;
mod library;
mod mail;
mod microsoft;
mod notice;
mod overlay;
mod settings;
mod snapshot;
mod spotlight;
mod ui;

use crate::{
    config::{self, Config, Theme},
    hints::{Rect, Selection},
    launcher::{self, Item, Kind},
    report,
};
use indexer_core::chat::Kind as Service;
use input::Command;
use launcher_window::LauncherWindow;
use objc2::{
    MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::{Retained, autoreleasepool},
    runtime::{AnyObject, NSObject, NSObjectProtocol, Sel},
    sel,
};
use objc2_app_kit::{
    NSAppearance, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSApplication,
    NSApplicationActivationPolicy, NSBackingStoreType, NSButton, NSControl,
    NSControlTextEditingDelegate, NSPanel, NSPasteboard, NSPasteboardTypeString,
    NSTextFieldDelegate, NSTextView, NSWindowDelegate, NSWindowStyleMask, NSWorkspace,
    NSWorkspaceDidActivateApplicationNotification,
};
use objc2_application_services::AXIsProcessTrusted;
use objc2_foundation::{NSArray, NSNotification, NSPoint, NSRect, NSSize, NSString, NSURL};
use std::{
    cell::{Cell, RefCell},
    ffi::c_void,
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    /// Set while an alert or the settings window is up, so a second one is not opened.
    static MODAL_OPEN: Cell<bool> = const { Cell::new(false) };
    static SETTINGS: RefCell<Option<Rc<settings::Settings>>> = const { RefCell::new(None) };
}

fn rect(value: Rect) -> NSRect {
    NSRect::new(
        NSPoint::new(value.origin.x, value.origin.y),
        NSSize::new(value.size.width, value.size.height),
    )
}

/// A panel that is kept alive by its owner rather than released when closed.
fn window(mtm: MainThreadMarker, frame: Rect, style: NSWindowStyleMask) -> Retained<NSPanel> {
    let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
        NSPanel::alloc(mtm),
        rect(frame),
        style,
        NSBackingStoreType::Buffered,
        false,
    );
    unsafe { panel.setReleasedWhenClosed(false) };
    panel
}

struct Hints {
    window: ax::Window,
    targets: Vec<ax::Target>,
    selection: Selection,
    overlay: overlay::Overlay,
}

struct Launcher {
    window: LauncherWindow,
    spotlight: spotlight::Spotlight,
    apps: Vec<launcher::App>,
    files: Vec<PathBuf>,
    library: library::Library,
    cloud: Vec<PathBuf>,
    messages: Vec<Item>,
    items: Vec<Item>,
    selected: usize,
    /// Identifies the query that pending Spotlight results belong to.
    generation: u64,
}

impl Launcher {
    fn open(&mut self, mtm: MainThreadMarker, recent_days: u16) {
        let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
        self.apps = launcher::scan_apps(&launcher::application_roots(&home));
        self.files.clear();
        self.cloud.clear();
        self.messages.clear();
        self.items.clear();
        self.generation += 1;
        self.window.open(mtm);
        self.spotlight.search(self.generation, "", recent_days);
    }

    fn close(&mut self) {
        self.generation += 1;
        self.window.close();
    }

    fn typed(&mut self, mtm: MainThreadMarker, recent_days: u16) {
        self.generation += 1;
        self.selected = 0;
        let query = self.window.query();
        if query.trim().is_empty() {
            self.files.clear();
            self.cloud.clear();
        }
        self.library.search(self.generation, &query);
        self.spotlight.search(self.generation, &query, recent_days);
        self.refresh(mtm);
    }

    /// Ranks what is known now. Files from the previous query stay until new ones arrive,
    /// and the ones that no longer match are dropped by the ranking.
    fn refresh(&mut self, mtm: MainThreadMarker) {
        let mut files = self.files.clone();
        files.extend(
            self.cloud
                .iter()
                .filter(|path| !self.files.contains(path))
                .cloned(),
        );
        self.items = launcher::results(&self.window.query(), &self.apps, &files, &self.messages);
        self.selected = self.selected.min(self.items.len().saturating_sub(1));
        self.draw(mtm);
    }

    fn draw(&mut self, mtm: MainThreadMarker) {
        let icons: Vec<_> = self.items.iter().map(launcher_window::icon_for).collect();
        self.window.show(mtm, &self.items, self.selected, &icons);
    }

    fn move_selection(&mut self, mtm: MainThreadMarker, step: isize) {
        let count = self.items.len() as isize;
        if count > 0 {
            self.selected = (self.selected as isize + step).rem_euclid(count) as usize;
            self.draw(mtm);
        }
    }

    fn pick(&mut self, index: usize, reveal: bool) {
        let Some(item) = self.items.get(index).cloned() else {
            return;
        };
        // Notes such as "not connected" have nothing to open.
        if item.kind == Kind::Mail && item.target.is_empty() {
            return;
        }
        self.close();
        if item.kind == Kind::Mail {
            open_target(&item.target);
            return;
        }
        if item.kind == Kind::Answer {
            if !item.target.is_empty() {
                let pasteboard = NSPasteboard::generalPasteboard();
                pasteboard.clearContents();
                pasteboard.setString_forType(&NSString::from_str(&item.target), unsafe {
                    NSPasteboardTypeString
                });
            }
            return;
        }
        let url = NSURL::fileURLWithPath(&NSString::from_str(&item.target));
        let workspace = NSWorkspace::sharedWorkspace();
        if reveal && Path::new(&item.target).exists() {
            workspace.activateFileViewerSelectingURLs(&NSArray::from_retained_slice(&[url]));
        } else {
            workspace.openURL(&url);
        }
    }
}

struct App {
    mtm: MainThreadMarker,
    status: ui::Status,
    config: Config,
    tap: Option<input::Tap>,
    hints: Option<Hints>,
    launcher: Launcher,
    hotkeys: hotkeys::HotKeys,
    notice: Option<notice::Notice>,
    notices: u64,
    needs_permission: bool,
    gmail: mail::Mail,
    microsoft: mail::Mail,
    /// Slack and Teams, in that order.
    chats: [chat::Chat; 2],
}

impl App {
    fn dismiss(&mut self) {
        input::active(false);
        self.hints.take();
        self.notice.take();
    }

    /// Shows a message on screen; it goes away by itself after a few seconds.
    fn say(&mut self, message: &str) {
        self.status.tooltip(message);
        self.notice = Some(notice::Notice::show(self.mtm, message));
        self.notices += 1;
        let shown = self.notices;
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(4));
            dispatch2::DispatchQueue::main().exec_async(move || {
                with_app(|app| {
                    if app.notices == shown && app.hints.is_none() {
                        app.notice.take();
                    }
                });
            });
        });
    }

    fn start_hints(&mut self) {
        self.dismiss();
        self.launcher.close();
        self.connect_keyboard();
        if self.tap.is_none() {
            self.needs_permission = true;
            return;
        }
        let window = match ax::Window::foreground() {
            Ok(window) => window,
            Err(error) => {
                self.say(error);
                return;
            }
        };
        let targets = window.targets();
        if targets.is_empty() || !window.still_focused() {
            self.say("No actionable controls were found in the current window.");
            return;
        }
        let mut selection = Selection::new(&self.config.alphabet, targets.len());
        let positions: Vec<_> = targets.iter().map(|target| target.bounds).collect();
        let overlay = overlay::Overlay::show(self.mtm, &positions, &selection.labels, &self.config);
        if overlay.len() == 0 {
            self.say("The hint overlay could not be displayed.");
            return;
        }
        selection.keep_visible(|index| overlay.shows_label(index));
        self.status
            .tooltip(&format!("{} controls. Escape closes hints.", overlay.len()));
        let assigned: Vec<_> = self
            .config
            .apps
            .iter()
            .enumerate()
            .filter(|(_, app)| !app.is_empty())
            .map(|(slot, app)| format!("{} {}", config::slot_key(slot), app_name(app)))
            .collect();
        if !assigned.is_empty() {
            self.notice = Some(notice::Notice::show(self.mtm, &assigned.join("   ·   ")));
        }
        input::active(true);
        self.hints = Some(Hints {
            window,
            targets,
            selection,
            overlay,
        });
    }

    fn toggle_launcher(&mut self) {
        self.dismiss();
        if self.launcher.window.is_open() {
            self.launcher.close();
        } else {
            self.launcher.open(self.mtm, self.config.recent_days);
        }
    }

    /// Puts the current settings into effect.
    fn apply(&mut self) {
        self.launcher.library.set_mail_app(&self.config.mail_app);
        self.launcher
            .library
            .set_folders(&self.config.cloud_folders);
        apply_theme(self.mtm, self.config.theme);
        input::configure(self.config.clone());
        self.hotkeys = hotkeys::HotKeys::register(&self.config);
        if !self.hotkeys.refused.is_empty() {
            let refused = self.hotkeys.refused.join(", ");
            self.say(&format!(
                "Another app already uses {refused}. Choose a different one in Settings."
            ));
        }
    }

    fn connect_keyboard(&mut self) {
        if self.tap.is_some() {
            return;
        }
        if unsafe { AXIsProcessTrusted() } {
            self.tap = input::Tap::install();
        }
        self.status.tooltip(if self.tap.is_some() {
            "Indexer is ready."
        } else {
            "Hints need Accessibility: choose Enable Permissions."
        });
    }

    fn handle(&mut self, command: Command) {
        match command {
            Command::Toggle => {
                if self.hints.is_some() {
                    self.dismiss();
                } else {
                    self.start_hints();
                }
            }
            Command::Launcher => self.toggle_launcher(),
            Command::Refresh => self.start_hints(),
            Command::Dismiss => self.dismiss(),
            Command::App(slot) => {
                let target = self.config.apps[slot].clone();
                self.dismiss();
                if !open_target(&target) {
                    self.say(&format!("Could not open {}.", app_name(&target)));
                }
            }
            Command::TapDisabled => {
                self.dismiss();
                self.tap.take();
                self.status
                    .tooltip("Keyboard capture paused. Use the Indexer menu to resume.");
            }
            Command::Backspace => {
                if let Some(hints) = self.hints.as_mut() {
                    hints.selection.backspace();
                    hints.overlay.show_matching(&hints.selection);
                }
            }
            Command::Letter(letter) => {
                let Some(hints) = self.hints.as_mut() else {
                    return;
                };
                let Some(index) = hints.selection.letter(letter) else {
                    hints.overlay.show_matching(&hints.selection);
                    return;
                };
                let Some(Hints {
                    window,
                    targets,
                    overlay,
                    ..
                }) = self.hints.take()
                else {
                    return;
                };
                input::active(false);
                self.notice.take();
                // Hide before an action that can open a menu or move focus.
                drop(overlay);
                if window.still_focused() && !targets[index].activate() {
                    self.say("That control could not be activated. Refresh hints and try again.");
                }
            }
        }
    }
}

fn app_name(target: &str) -> String {
    if config::is_web_address(target) {
        return "Link".into();
    }
    Path::new(target).file_stem().map_or_else(
        || target.to_owned(),
        |name| name.to_string_lossy().into_owned(),
    )
}

fn open_target(target: &str) -> bool {
    let target = NSString::from_str(target);
    let url = if target.to_string().starts_with("message://")
        || config::is_web_address(&target.to_string())
    {
        NSURL::URLWithString(&target)
    } else {
        Some(NSURL::fileURLWithPath(&target))
    };
    url.is_some_and(|url| NSWorkspace::sharedWorkspace().openURL(&url))
}

fn apply_theme(mtm: MainThreadMarker, theme: Theme) {
    let name = match theme {
        Theme::System => None,
        Theme::Light => Some(unsafe { NSAppearanceNameAqua }),
        Theme::Dark => Some(unsafe { NSAppearanceNameDarkAqua }),
    };
    let appearance = name.and_then(NSAppearance::appearanceNamed);
    NSApplication::sharedApplication(mtm).setAppearance(appearance.as_deref());
}

fn current_settings() -> Option<Rc<settings::Settings>> {
    SETTINGS.with_borrow(Clone::clone)
}

/// Handles a command, then shows anything that must wait until the state is free.
fn run_command(command: Command) {
    let needs_permission = with_app(|app| {
        app.handle(command);
        std::mem::take(&mut app.needs_permission).then_some(app.mtm)
    });
    if let Some(Some(mtm)) = needs_permission {
        enable_permissions(mtm);
    }
}

/// Runs `work` unless the state is already in use, as happens when closing a window
/// makes AppKit call back into the app.
fn with_app<T>(work: impl FnOnce(&mut App) -> T) -> Option<T> {
    APP.with(|app| app.try_borrow_mut().ok()?.as_mut().map(work))
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    pub struct Controller;

    impl Controller {
        #[unsafe(method(showHints:))]
        fn show_hints(&self, _sender: Option<&AnyObject>) {
            run_command(Command::Toggle);
        }

        #[unsafe(method(showLauncher:))]
        fn show_launcher(&self, _sender: Option<&AnyObject>) {
            with_app(App::toggle_launcher);
        }

        #[unsafe(method(openSettings:))]
        fn open_settings(&self, _sender: Option<&AnyObject>) {
            open_settings(self);
        }

        #[unsafe(method(saveSettings:))]
        fn save_settings(&self, _sender: Option<&AnyObject>) {
            save_settings();
        }

        #[unsafe(method(cancelSettings:))]
        fn cancel_settings(&self, _sender: Option<&AnyObject>) {
            if let Some(settings) = current_settings() {
                settings.close();
            }
        }

        #[unsafe(method(mailAppChanged:))]
        fn mail_app_changed(&self, _sender: Option<&AnyObject>) {
            if let Some(settings) = current_settings() {
                settings.describe_mail_app();
            }
        }

        #[unsafe(method(syncSource:))]
        fn sync_source(&self, sender: Option<&NSButton>) {
            let Some(tag) = sender.map(|button| button.tag()) else {
                return;
            };
            with_app(|app| match tag {
                1 => app.gmail.sync_now(),
                2 => app.microsoft.sync_now(),
                3 => app.chats[0].sync_now(),
                4 => app.chats[1].sync_now(),
                _ => app.launcher.library.rescan(),
            });
        }

        #[unsafe(method(connectChat:))]
        fn connect_chat(&self, sender: Option<&NSButton>) {
            let (Some(kind), Some(settings)) = (service(sender), current_settings()) else {
                return;
            };
            let (client, tenant) = settings.chat_ids(kind);
            match chat::registration(kind, &client, &tenant) {
                Ok(registration) => {
                    settings.index_chat(kind);
                    with_app(|app| {
                        match kind {
                            Service::Slack => app.config.slack = true,
                            Service::Teams => app.config.teams = true,
                        }
                        if let Err(error) = config::save(&app.config) {
                            app.say(&error);
                        }
                        app.chats[kind as usize].set_enabled(true);
                        app.chats[kind as usize].connect(registration);
                    });
                }
                Err(error) => settings.say(&error),
            }
        }

        #[unsafe(method(syncChat:))]
        fn sync_chat(&self, sender: Option<&NSButton>) {
            if let Some(kind) = service(sender) {
                with_app(|app| app.chats[kind as usize].sync_now());
            }
        }

        #[unsafe(method(disconnectChat:))]
        fn disconnect_chat(&self, sender: Option<&NSButton>) {
            if let Some(kind) = service(sender) {
                with_app(|app| app.chats[kind as usize].disconnect());
            }
        }

        #[unsafe(method(connectGmail:))]
        fn connect_gmail(&self, _sender: Option<&AnyObject>) {
            let Some(settings) = current_settings() else {
                return;
            };
            if indexer_core::builtin::google().is_some() {
                sign_in(mail::Provider::Gmail, String::new());
            } else if let Some(file) = settings.choose_client_file(self.mtm()) {
                sign_in(mail::Provider::Gmail, file.to_string_lossy().into_owned());
            }
        }

        #[unsafe(method(connectMicrosoft:))]
        fn connect_microsoft(&self, _sender: Option<&AnyObject>) {
            let Some(settings) = current_settings() else {
                return;
            };
            let client = match indexer_core::builtin::microsoft() {
                Some(client) => client.to_owned(),
                None => settings.microsoft_client_id(),
            };
            if indexer_core::microsoft::valid_client_id(client.trim()) {
                sign_in(mail::Provider::Microsoft, client);
            } else {
                settings.say("Enter the Application (client) ID from Microsoft Entra.");
            }
        }

        #[unsafe(method(disconnectMicrosoft:))]
        fn disconnect_microsoft(&self, _sender: Option<&AnyObject>) {
            with_app(|app| app.microsoft.disconnect());
        }

        #[unsafe(method(syncMicrosoft:))]
        fn sync_microsoft(&self, _sender: Option<&AnyObject>) {
            with_app(|app| app.microsoft.sync_now());
        }

        #[unsafe(method(disconnectGmail:))]
        fn disconnect_gmail(&self, _sender: Option<&AnyObject>) {
            with_app(|app| app.gmail.disconnect());
        }

        #[unsafe(method(syncGmail:))]
        fn sync_gmail(&self, _sender: Option<&AnyObject>) {
            with_app(|app| app.gmail.sync_now());
        }

        #[unsafe(method(useLayout:))]
        fn use_layout(&self, sender: &NSButton) {
            if let Some(settings) = current_settings() {
                settings.use_layout(sender.tag() as usize);
            }
        }

        #[unsafe(method(chooseApp:))]
        fn choose_app(&self, sender: &NSButton) {
            if let Some(settings) = current_settings() {
                settings.choose_app(self.mtm(), sender.tag() as usize);
            }
        }

        #[unsafe(method(importSettings:))]
        fn import_settings(&self, _sender: Option<&AnyObject>) {
            if let Some(settings) = current_settings() {
                settings.import(self.mtm());
            }
        }

        #[unsafe(method(exportSettings:))]
        fn export_settings(&self, _sender: Option<&AnyObject>) {
            if let Some(settings) = current_settings() {
                settings.export(self.mtm());
            }
        }

        #[unsafe(method(restoreDefaults:))]
        fn restore_defaults(&self, _sender: Option<&AnyObject>) {
            if let Some(settings) = current_settings() {
                settings.restore_defaults();
            }
        }

        #[unsafe(method(enablePermissions:))]
        fn enable_permissions(&self, _sender: Option<&AnyObject>) {
            enable_permissions(self.mtm());
        }

        #[unsafe(method(quit:))]
        fn quit(&self, _sender: Option<&AnyObject>) {
            with_app(App::dismiss);
            NSApplication::sharedApplication(self.mtm()).terminate(None);
        }

        #[unsafe(method(applicationChanged:))]
        fn application_changed(&self, _notification: &NSNotification) {
            with_app(|app| {
                if app.hints.as_ref().is_some_and(|hints| !hints.window.still_focused()) {
                    app.dismiss();
                }
            });
        }

        #[unsafe(method(pickRow:))]
        fn pick_row(&self, sender: &NSButton) {
            let index = sender.tag();
            with_app(|app| app.launcher.pick(index as usize, false));
        }
    }

    unsafe impl NSObjectProtocol for Controller {}

    unsafe impl NSControlTextEditingDelegate for Controller {
        #[unsafe(method(controlTextDidChange:))]
        fn text_changed(&self, _notification: &NSNotification) {
            with_app(|app| app.launcher.typed(app.mtm, app.config.recent_days));
        }

        #[unsafe(method(control:textView:doCommandBySelector:))]
        fn command(&self, _control: &NSControl, _editor: &NSTextView, command: Sel) -> bool {
            with_app(|app| launcher_key(app, command)).unwrap_or(false)
        }
    }

    unsafe impl NSTextFieldDelegate for Controller {}

    unsafe impl NSWindowDelegate for Controller {
        #[unsafe(method(windowDidResignKey:))]
        fn resigned_key(&self, _notification: &NSNotification) {
            with_app(|app| app.launcher.close());
        }
    }
);

impl Controller {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        unsafe { msg_send![super(this), init] }
    }
}

fn launcher_key(app: &mut App, command: Sel) -> bool {
    if command == sel!(moveUp:) {
        app.launcher.move_selection(app.mtm, -1);
    } else if command == sel!(moveDown:) {
        app.launcher.move_selection(app.mtm, 1);
    } else if command == sel!(insertNewline:) {
        app.launcher.pick(app.launcher.selected, false);
    } else if command == sel!(insertNewlineIgnoringFieldEditor:) {
        // Option-Return shows the item in Finder.
        app.launcher.pick(app.launcher.selected, true);
    } else if command == sel!(cancelOperation:) {
        app.launcher.close();
    } else {
        return false;
    }
    true
}

fn information(app: &App) -> String {
    let accessibility = if unsafe { AXIsProcessTrusted() } {
        "Allowed"
    } else {
        "Not allowed. Hints will not work until you choose Enable Permissions in the menu."
    };
    let shortcuts = if app.hotkeys.refused.is_empty() {
        "Registered".to_owned()
    } else {
        format!("Taken by another app: {}", app.hotkeys.refused.join(", "))
    };
    format!(
        "Indexer for macOS {}\nAccessibility permission: {accessibility}\n\
         Global shortcuts: {shortcuts}\n\
         Settings file: ~/Library/Application Support/Indexer/keyboard.conf",
        env!("CARGO_PKG_VERSION")
    )
}

fn sources(library: &library::Library) -> Vec<settings::SourceInfo> {
    let row = |items: String, disk: u64, synced: String| settings::SourceInfo {
        items,
        disk: report::size(disk),
        synced,
    };
    let (cloud, scanned) = library.stats();
    let total = config::data_directory().map_or(0, |folder| report::folder_size(&folder));
    // Cloud folder names are held in memory only.
    let mut rows = vec![row(
        cloud.to_string(),
        0,
        scanned.map_or_else(|| "Never".into(), report::ago),
    )];
    let mut mail_bytes = 0;
    for provider in mail::Provider::ALL {
        let (messages, bytes, synced) = provider.info();
        mail_bytes += bytes;
        rows.push(row(
            messages.map_or_else(|| "—".into(), |count| count.to_string()),
            bytes,
            synced.unwrap_or_else(|| "Never".into()),
        ));
    }
    for kind in Service::ALL {
        let (messages, bytes, synced) = chat::info(kind);
        mail_bytes += bytes;
        rows.push(row(
            messages.map_or_else(|| "—".into(), |count| count.to_string()),
            bytes,
            synced.unwrap_or_else(|| "Never".into()),
        ));
    }
    rows.push(row(
        String::new(),
        total.saturating_sub(mail_bytes),
        String::new(),
    ));
    rows.push(row(String::new(), total, String::new()));
    rows
}

fn refresh_sources() {
    let Some(settings) = current_settings() else {
        return;
    };
    if let Some(sources) = with_app(|app| sources(&app.launcher.library)) {
        settings.show_sources(&sources);
    }
}

fn open_settings(controller: &Controller) {
    if let Some(open) = current_settings()
        && open.is_open()
    {
        ui::activate(controller.mtm());
        open.present();
        return;
    }
    let mtm = controller.mtm();
    let state = with_app(|app| {
        app.dismiss();
        app.launcher.close();
        (
            app.config.clone(),
            information(app),
            app.launcher.library.summary(),
        )
    });
    let Some((config, information, cloud)) = state else {
        return;
    };
    let settings = Rc::new(settings::Settings::new(
        mtm,
        controller,
        &config,
        &information,
    ));
    for provider in mail::Provider::ALL {
        settings.show_mail(provider, &provider.status());
    }
    for kind in Service::ALL {
        settings.show_chat(kind, &chat::status(kind));
    }
    settings.show_cloud(&cloud);
    settings.show_indexed("Counting what is searchable…");
    SETTINGS.set(Some(settings.clone()));
    counts::start(|report| {
        if let Some(settings) = current_settings() {
            settings.show_indexed(&report);
        }
    });
    refresh_sources();
    ui::activate(mtm);
    settings.present();
}

fn save_settings() {
    let Some(settings) = current_settings() else {
        return;
    };
    let Some(config) = settings.save() else {
        return;
    };
    settings.close();
    with_app(|app| {
        let gmail = app.config.gmail != config.gmail;
        let chats_changed = [
            app.config.slack != config.slack,
            app.config.teams != config.teams,
        ];
        let microsoft = app.config.microsoft != config.microsoft;
        app.config = config;
        app.apply();
        if gmail {
            app.gmail.set_enabled(app.config.gmail);
        }
        if microsoft {
            app.microsoft.set_enabled(app.config.microsoft);
        }
        let chats_on = [app.config.slack, app.config.teams];
        for ((chat, changed), on) in app.chats.iter().zip(chats_changed).zip(chats_on) {
            if changed {
                chat.set_enabled(on);
            }
        }
        if app.hotkeys.refused.is_empty() {
            app.say("Settings saved.");
        }
    });
}

fn service(sender: Option<&NSButton>) -> Option<Service> {
    let tag = usize::try_from(sender?.tag()).ok()?;
    Service::ALL.get(tag).copied()
}

fn chat_status(kind: Service, status: String) {
    if let Some(settings) = current_settings() {
        settings.show_chat(kind, &status);
    }
    refresh_sources();
}

fn mail_status(provider: mail::Provider, status: String) {
    if let Some(settings) = current_settings() {
        settings.show_mail(provider, &status);
    }
    refresh_sources();
}

/// Signing in is asking for the mail to be indexed.
fn sign_in(provider: mail::Provider, input: String) {
    if let Some(settings) = current_settings() {
        settings.index_mail(provider);
    }
    with_app(|app| {
        match provider {
            mail::Provider::Gmail => app.config.gmail = true,
            mail::Provider::Microsoft => app.config.microsoft = true,
        }
        if let Err(error) = config::save(&app.config) {
            app.say(&error);
        }
        let worker = match provider {
            mail::Provider::Gmail => &app.gmail,
            mail::Provider::Microsoft => &app.microsoft,
        };
        worker.set_enabled(true);
        worker.connect(input);
    });
}

fn library_found(found: library::Found) {
    with_app(|app| {
        if app.launcher.generation == found.generation && app.launcher.window.is_open() {
            app.launcher.cloud = found.cloud;
            app.launcher.messages = found.mail;
            app.launcher.refresh(app.mtm);
        }
    });
}

fn enable_permissions(mtm: MainThreadMarker) {
    if MODAL_OPEN.replace(true) {
        return;
    }
    request_permissions(mtm);
    MODAL_OPEN.set(false);
}

fn request_permissions(mtm: MainThreadMarker) {
    with_app(App::dismiss);
    ui::request_permissions();
    let connected = with_app(|app| {
        app.connect_keyboard();
        app.tap.is_some()
    });
    if connected == Some(true) {
        ui::alert(
            mtm,
            "Keyboard shortcuts are enabled",
            "Indexer already has the permissions it needs.",
        );
        return;
    }
    ui::alert(
        mtm,
        "Enable keyboard shortcuts",
        "Allow Indexer in System Settings → Privacy & Security → Accessibility, which opens next. If Indexer is already listed, remove it and add it again. Then quit and reopen Indexer.",
    );
    let pane = NSString::from_str(
        "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility",
    );
    if let Some(url) = NSURL::URLWithString(&pane) {
        NSWorkspace::sharedWorkspace().openURL(&url);
    }
}

unsafe extern "C-unwind" fn on_work(_: *mut c_void) {
    autoreleasepool(|_| {
        while let Some(command) = input::next_command() {
            run_command(command);
        }
    });
}

fn files_found(generation: u64, files: Vec<PathBuf>) {
    with_app(|app| {
        if app.launcher.generation == generation && app.launcher.window.is_open() {
            app.launcher.files = files;
            app.launcher.refresh(app.mtm);
        }
    });
}

pub fn run() {
    let Some(mtm) = MainThreadMarker::new() else {
        eprintln!("Indexer must start on the main thread.");
        std::process::exit(1);
    };
    let application = NSApplication::sharedApplication(mtm);
    application.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let controller = Controller::new(mtm);

    let mut arguments = std::env::args_os().skip(1);
    if arguments.next().is_some_and(|flag| flag == "--snapshot") {
        let folder = PathBuf::from(arguments.next().unwrap_or_else(|| "snapshot".into()));
        if let Err(error) = autoreleasepool(|_| snapshot::save(mtm, &controller, &folder)) {
            eprintln!("{error}");
            std::process::exit(1);
        }
        return;
    }

    if input::install_action_source(on_work).is_none() || !hotkeys::install_handler() {
        ui::alert(
            mtm,
            "Indexer could not start",
            "Could not create the keyboard command source.",
        );
        return;
    }
    let config = config::load().unwrap_or_else(|error| {
        ui::alert(mtm, "Indexer shortcut settings", &error);
        Config::default()
    });
    ui::install_edit_menu(mtm);
    unsafe {
        NSWorkspace::sharedWorkspace()
            .notificationCenter()
            .addObserver_selector_name_object(
                &controller,
                sel!(applicationChanged:),
                Some(NSWorkspaceDidActivateApplicationNotification),
                None,
            );
    }
    let mut app = App {
        hotkeys: hotkeys::HotKeys::default(),
        notice: None,
        notices: 0,
        needs_permission: false,
        gmail: mail::Mail::start(mail::Provider::Gmail, config.gmail, mail_status),
        microsoft: mail::Mail::start(mail::Provider::Microsoft, config.microsoft, mail_status),
        chats: [
            chat::Chat::start(Service::Slack, config.slack, chat_status),
            chat::Chat::start(Service::Teams, config.teams, chat_status),
        ],
        mtm,
        status: ui::Status::new(mtm, &controller),
        config,
        tap: None,
        hints: None,
        launcher: Launcher {
            window: LauncherWindow::new(mtm, &controller),
            spotlight: spotlight::Spotlight::start(files_found),
            apps: Vec::new(),
            files: Vec::new(),
            library: library::Library::start(library_found, refresh_sources),
            cloud: Vec::new(),
            messages: Vec::new(),
            items: Vec::new(),
            selected: 0,
            generation: 0,
        },
    };
    app.connect_keyboard();
    app.apply();
    APP.with_borrow_mut(|state| *state = Some(app));
    application.run();
    APP.with_borrow_mut(Option::take);
}
