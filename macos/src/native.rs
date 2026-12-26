mod ax;
mod ffi;
mod input;
mod ui;

use crate::{
    config::{self, Config},
    hints::Selection,
};
use ffi::*;
use input::Command;
use std::cell::{Cell, RefCell};
use std::ffi::CStr;

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    static SETTINGS_OPEN: Cell<bool> = const { Cell::new(false) };
}

struct App {
    status: ui::Status,
    config: Config,
    tap: Option<input::Tap>,
    session: Option<Session>,
}

struct Session {
    window: ax::Window,
    targets: Vec<ax::Target>,
    selection: Selection,
    overlay: ui::Overlay,
}

impl App {
    fn dismiss(&mut self) {
        input::active(false);
        self.session.take();
    }

    fn start_hints(&mut self) {
        self.dismiss();
        if self.tap.is_none() {
            self.connect_keyboard();
        }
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
        let overlay = ui::Overlay::show(&positions, &selection.labels);
        if overlay.len() == 0 {
            self.status
                .tooltip("The hint overlay could not be displayed.");
            return;
        }
        selection.keep_visible(|index| overlay.shows_label(index));
        self.status
            .tooltip(&format!("{} controls. Escape closes hints.", overlay.len()));
        input::active(true);
        self.session = Some(Session {
            window,
            targets,
            selection,
            overlay,
        });
    }

    fn connect_keyboard(&mut self) {
        if self.tap.is_some() {
            return;
        }
        if unsafe { AXIsProcessTrusted() } {
            self.tap = input::Tap::install();
        }
        self.status.tooltip(if self.tap.is_some() {
            "Indexer keyboard hints are available."
        } else {
            "Choose Enable Permissions from the Indexer menu."
        });
    }

    fn handle(&mut self, command: Command) {
        match command {
            Command::Toggle => {
                if self.session.is_some() {
                    self.dismiss();
                } else {
                    self.start_hints();
                }
            }
            Command::Refresh => self.start_hints(),
            Command::Dismiss => self.dismiss(),
            Command::TapDisabled => {
                self.dismiss();
                self.tap.take();
                self.status
                    .tooltip("Keyboard capture paused. Use the Indexer menu to resume.");
            }
            Command::Backspace => {
                if let Some(session) = self.session.as_mut() {
                    session.selection.backspace();
                    session.overlay.show_matching(&session.selection);
                }
            }
            Command::Letter(letter) => {
                let Some(session) = self.session.as_mut() else {
                    return;
                };
                if let Some(index) = session.selection.letter(letter) {
                    // Hide before invoking an action that can open a menu or move focus.
                    let Session {
                        window,
                        targets,
                        overlay,
                        ..
                    } = self.session.take().unwrap();
                    input::active(false);
                    drop(overlay);
                    if window.still_focused() && !targets[index].activate() {
                        self.status.tooltip(
                            "That control could not be activated. Refresh hints and try again.",
                        );
                    }
                } else {
                    session.overlay.show_matching(&session.selection);
                }
            }
        }
    }
}

#[cfg_attr(target_os = "macos", link(name = "AppKit", kind = "framework"))]
unsafe extern "C" {
    fn NSApplicationLoad() -> i8;
}

pub fn run() {
    let _pool = Pool::new();
    if unsafe { NSApplicationLoad() } == 0 {
        eprintln!("AppKit could not initialize.");
        return;
    }
    let app = unsafe { msg!(class(c"NSApplication"), c"sharedApplication" => Id) };
    unsafe {
        msg!(app, c"setActivationPolicy:" => i8, isize => 1);
    }
    let Err(error) = launch(app) else { return };
    ui::alert("Indexer could not start", &error);
}

fn launch(application: Id) -> Result<(), String> {
    let _source =
        input::ActionSource::new(on_work).ok_or("Could not create the keyboard command source.")?;
    let status = ui::Status::new(target_class()?).ok_or("Could not create the Indexer menu.")?;
    let config = match config::load() {
        Ok(config) => config,
        Err(error) => {
            ui::alert("Indexer shortcut settings", &error);
            Config::default()
        }
    };
    input::configure(config.clone());
    let mut controller = App {
        status,
        config,
        tap: None,
        session: None,
    };
    controller.connect_keyboard();
    APP.with_borrow_mut(|state| *state = Some(controller));
    unsafe {
        msg!(application, c"run" => ());
    }
    APP.with_borrow_mut(|state| state.take());
    Ok(())
}

fn target_class() -> Result<Id, String> {
    type Method = unsafe extern "C" fn(Id, Sel, Id);
    let actions: [(&CStr, Method); 7] = [
        (c"showIndexerHints:", on_show),
        (c"openIndexerSettings:", on_settings),
        (c"saveIndexerSettings:", on_settings_save),
        (c"cancelIndexerSettings:", on_settings_cancel),
        (c"enableIndexerPermissions:", on_permissions),
        (c"quitIndexer:", on_quit),
        (c"indexerApplicationChanged:", on_focus_changed),
    ];
    unsafe {
        let target =
            objc_allocateClassPair(class(c"NSObject"), c"IndexerKeyboardMenuTarget".as_ptr(), 0);
        if target.is_null() {
            return Err("Could not initialize menu actions.".into());
        }
        for (name, action) in actions {
            if class_addMethod(target, selector(name), action as *const _, c"v@:@".as_ptr()) == 0 {
                return Err("Could not register a menu action.".into());
            }
        }
        objc_registerClassPair(target);
        Ok(target)
    }
}

fn with_app(work: impl FnOnce(&mut App)) {
    APP.with(|app| {
        if let Ok(mut app) = app.try_borrow_mut()
            && let Some(app) = app.as_mut()
        {
            work(app);
        }
    });
}

unsafe extern "C" fn on_work(_: Id) {
    let _pool = Pool::new();
    while let Some(command) = input::next_command() {
        with_app(|app| app.handle(command));
    }
}

unsafe extern "C" fn on_show(_: Id, _: Sel, _: Id) {
    let _pool = Pool::new();
    with_app(|app| app.handle(Command::Toggle));
}

unsafe extern "C" fn on_settings(target: Id, _: Sel, _: Id) {
    if SETTINGS_OPEN.replace(true) {
        return;
    }
    let _pool = Pool::new();
    let mut config = Config::default();
    with_app(|app| {
        app.dismiss();
        config = app.config.clone();
    });
    input::pause(true);
    let updated = ui::edit_settings(&config, target);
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

fn finish_settings(result: isize) {
    unsafe {
        let app = msg!(class(c"NSApplication"), c"sharedApplication" => Id);
        msg!(app, c"stopModalWithCode:" => (), isize => result);
    }
}

unsafe extern "C" fn on_settings_save(_: Id, _: Sel, _: Id) {
    finish_settings(1000);
}

unsafe extern "C" fn on_settings_cancel(_: Id, _: Sel, _: Id) {
    finish_settings(1001);
}

unsafe extern "C" fn on_permissions(_: Id, _: Sel, _: Id) {
    let _pool = Pool::new();
    with_app(App::dismiss);
    ui::request_permissions();
    with_app(App::connect_keyboard);
    let mut connected = false;
    with_app(|app| connected = app.tap.is_some());
    if !connected {
        ui::alert(
            "Enable keyboard hints",
            "Allow Indexer in System Settings → Privacy & Security → Accessibility. If macOS requests Input Monitoring, allow it there too. Then choose Show Hints from the Indexer menu or quit and reopen Indexer.",
        );
    }
}

unsafe extern "C" fn on_focus_changed(_: Id, _: Sel, _: Id) {
    with_app(|app| {
        if let Some(session) = app.session.as_ref()
            && !session.window.still_focused()
        {
            app.dismiss();
        }
    });
}

unsafe extern "C" fn on_quit(_: Id, _: Sel, _: Id) {
    with_app(App::dismiss);
    unsafe {
        msg!(msg!(class(c"NSApplication"), c"sharedApplication" => Id), c"terminate:" => (), Id => NIL);
    }
}
