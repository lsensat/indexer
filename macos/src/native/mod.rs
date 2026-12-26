//! The macOS app: state, commands and the object that receives AppKit callbacks.

mod ax;
mod input;
mod launcher_window;
mod overlay;
mod snapshot;
mod spotlight;
mod ui;

use crate::{
    config::{self, Config},
    hints::{Rect, Selection},
    launcher::{self, Item, Kind},
};
use input::Command;
use launcher_window::LauncherWindow;
use objc2::{
    MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::{Retained, autoreleasepool},
    runtime::{AnyObject, NSObject, NSObjectProtocol, Sel},
    sel,
};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSButton, NSControl,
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
};

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    static SETTINGS_OPEN: Cell<bool> = const { Cell::new(false) };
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
    items: Vec<Item>,
    selected: usize,
    /// Identifies the query that pending Spotlight results belong to.
    generation: u64,
}

impl Launcher {
    fn open(&mut self, mtm: MainThreadMarker) {
        let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
        self.apps = launcher::scan_apps(&launcher::application_roots(&home));
        self.files.clear();
        self.items.clear();
        self.generation += 1;
        self.window.open(mtm);
    }

    fn close(&mut self) {
        self.generation += 1;
        self.window.close();
    }

    fn typed(&mut self, mtm: MainThreadMarker) {
        self.generation += 1;
        self.selected = 0;
        self.spotlight.search(self.generation, &self.window.query());
        self.refresh(mtm);
    }

    /// Ranks what is known now. Files from the previous query stay until new ones arrive,
    /// and the ones that no longer match are dropped by the ranking.
    fn refresh(&mut self, mtm: MainThreadMarker) {
        self.items = launcher::results(&self.window.query(), &self.apps, &self.files);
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
        self.close();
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
}

impl App {
    fn dismiss(&mut self) {
        input::active(false);
        self.hints.take();
    }

    fn start_hints(&mut self) {
        self.dismiss();
        self.launcher.close();
        self.connect_keyboard();
        if self.tap.is_none() {
            self.status
                .tooltip("Enable Accessibility in System Settings to start keyboard hints.");
            return;
        }
        let window = match ax::Window::foreground() {
            Ok(window) => window,
            Err(error) => {
                self.status.tooltip(error);
                return;
            }
        };
        let targets = window.targets();
        if targets.is_empty() || !window.still_focused() {
            self.status
                .tooltip("No actionable controls were exposed in the current window.");
            return;
        }
        let mut selection = Selection::new(&self.config.alphabet, targets.len());
        let positions: Vec<_> = targets.iter().map(|target| target.bounds).collect();
        let overlay = overlay::Overlay::show(self.mtm, &positions, &selection.labels);
        if overlay.len() == 0 {
            self.status
                .tooltip("The hint overlay could not be displayed.");
            return;
        }
        selection.keep_visible(|index| overlay.shows_label(index));
        self.status
            .tooltip(&format!("{} controls. Escape closes hints.", overlay.len()));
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
            self.launcher.open(self.mtm);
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
            "Indexer shortcuts are available."
        } else {
            "Choose Enable Permissions from the Indexer menu."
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
                // Hide before an action that can open a menu or move focus.
                drop(overlay);
                if window.still_focused() && !targets[index].activate() {
                    self.status.tooltip(
                        "That control could not be activated. Refresh hints and try again.",
                    );
                }
            }
        }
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
            with_app(|app| app.handle(Command::Toggle));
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
            NSApplication::sharedApplication(self.mtm()).stopModalWithCode(ui::SAVE_RESPONSE);
        }

        #[unsafe(method(cancelSettings:))]
        fn cancel_settings(&self, _sender: Option<&AnyObject>) {
            NSApplication::sharedApplication(self.mtm()).stopModalWithCode(ui::CANCEL_RESPONSE);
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
            with_app(|app| app.launcher.typed(app.mtm));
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

fn open_settings(controller: &Controller) {
    if SETTINGS_OPEN.replace(true) {
        return;
    }
    let mtm = controller.mtm();
    let config = with_app(|app| {
        app.dismiss();
        app.launcher.close();
        app.config.clone()
    })
    .unwrap_or_default();
    input::pause(true);
    let updated = ui::Settings::new(mtm, controller, &config).run(mtm);
    input::pause(false);
    SETTINGS_OPEN.set(false);
    if let Some(updated) = updated {
        input::configure(updated.clone());
        with_app(|app| {
            app.config = updated;
            app.status.tooltip("Keyboard shortcuts saved.");
        });
    }
}

fn enable_permissions(mtm: MainThreadMarker) {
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
            with_app(|app| app.handle(command));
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

    if input::install_action_source(on_work).is_none() {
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
    input::configure(config.clone());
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
            items: Vec::new(),
            selected: 0,
            generation: 0,
        },
    };
    app.connect_keyboard();
    APP.with_borrow_mut(|state| *state = Some(app));
    application.run();
    APP.with_borrow_mut(Option::take);
}
