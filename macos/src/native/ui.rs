//! The menu bar item, the settings window, alerts and permission prompts.

use super::{Controller, rect, window};
use crate::{config::Config, hints::Rect};
use objc2::{MainThreadMarker, MainThreadOnly, rc::Retained, runtime::Sel, sel};
use objc2_app_kit::{
    NSAlert, NSApplication, NSBezelStyle, NSButton, NSColor, NSFloatingWindowLevel, NSImage,
    NSMenu, NSMenuItem, NSModalResponse, NSPanel, NSStatusBar, NSStatusItem, NSTextField,
    NSVariableStatusItemLength, NSView, NSVisualEffectBlendingMode, NSVisualEffectMaterial,
    NSVisualEffectView, NSWindowStyleMask,
};
use objc2_application_services::{
    AXIsProcessTrusted, AXIsProcessTrustedWithOptions, kAXTrustedCheckOptionPrompt,
};
use objc2_core_foundation::{CFBoolean, CFDictionary, kCFBooleanTrue};
use objc2_core_graphics::CGRequestListenEventAccess;
use objc2_foundation::NSString;

pub const SAVE_RESPONSE: NSModalResponse = 1000;
pub const CANCEL_RESPONSE: NSModalResponse = 1001;

fn menu_item(mtm: MainThreadMarker, title: &str, action: Sel, key: &str) -> Retained<NSMenuItem> {
    unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(title),
            Some(action),
            &NSString::from_str(key),
        )
    }
}

pub struct Status {
    item: Retained<NSStatusItem>,
    mtm: MainThreadMarker,
}

impl Status {
    pub fn new(mtm: MainThreadMarker, controller: &Controller) -> Self {
        let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
        if let Some(button) = item.button(mtm) {
            match NSImage::imageWithSystemSymbolName_accessibilityDescription(
                &NSString::from_str("keyboard"),
                Some(&NSString::from_str("Indexer")),
            ) {
                Some(image) => button.setImage(Some(&image)),
                None => button.setTitle(&NSString::from_str("Indexer")),
            }
        }
        let menu = NSMenu::new(mtm);
        for (title, action, key) in [
            ("Open Launcher", sel!(showLauncher:), ""),
            ("Show Hints", sel!(showHints:), ""),
            ("Settings…", sel!(openSettings:), ","),
            ("Enable Permissions…", sel!(enablePermissions:), ""),
            ("Quit Indexer", sel!(quit:), "q"),
        ] {
            let entry = menu_item(mtm, title, action, key);
            unsafe { entry.setTarget(Some(controller)) };
            menu.addItem(&entry);
        }
        item.setMenu(Some(&menu));
        Self { item, mtm }
    }

    pub fn tooltip(&self, message: &str) {
        if let Some(button) = self.item.button(self.mtm) {
            button.setToolTip(Some(&NSString::from_str(message)));
        }
    }
}

/// An accessory app shows no menu bar, but text fields need these for copy and paste.
pub fn install_edit_menu(mtm: MainThreadMarker) {
    let edit = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Edit"));
    for (title, action, key) in [
        ("Cut", sel!(cut:), "x"),
        ("Copy", sel!(copy:), "c"),
        ("Paste", sel!(paste:), "v"),
        ("Select All", sel!(selectAll:), "a"),
    ] {
        edit.addItem(&menu_item(mtm, title, action, key));
    }
    let holder = NSMenuItem::new(mtm);
    holder.setSubmenu(Some(&edit));
    let main = NSMenu::new(mtm);
    main.addItem(&holder);
    NSApplication::sharedApplication(mtm).setMainMenu(Some(&main));
}

#[allow(deprecated)] // The replacement needs macOS 14.
fn activate(mtm: MainThreadMarker) {
    NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
}

pub fn alert(mtm: MainThreadMarker, title: &str, message: &str) {
    activate(mtm);
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&NSString::from_str(title));
    alert.setInformativeText(&NSString::from_str(message));
    alert.addButtonWithTitle(&NSString::from_str("OK"));
    alert.runModal();
}

pub struct Settings {
    pub window: Retained<NSPanel>,
    pub content: Retained<NSView>,
    fields: Vec<Retained<NSTextField>>,
    status: Retained<NSTextField>,
}

impl Settings {
    pub fn new(mtm: MainThreadMarker, controller: &Controller, config: &Config) -> Self {
        let frame = Rect::new(0.0, 0.0, 454.0, 293.0);
        let panel = window(
            mtm,
            frame,
            NSWindowStyleMask::Titled | NSWindowStyleMask::FullSizeContentView,
        );
        panel.setTitle(&NSString::from_str("Indexer Settings"));
        panel.setTitlebarAppearsTransparent(true);
        // Panels hide while their app is inactive, which a menu bar app often is.
        panel.setHidesOnDeactivate(false);
        panel.setLevel(NSFloatingWindowLevel);

        // The system menu material follows light and dark appearance.
        let backdrop =
            NSVisualEffectView::initWithFrame(NSVisualEffectView::alloc(mtm), rect(frame));
        backdrop.setMaterial(NSVisualEffectMaterial::Menu);
        backdrop.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        panel.setContentView(Some(&backdrop));

        let definitions = [
            ("Activate hints", config.activation.to_string()),
            ("Open launcher", config.launcher.to_string()),
            ("Refresh hints", config.refresh.to_string()),
            ("Hint letters", config.alphabet.clone()),
        ];
        let mut fields = Vec::new();
        for (index, (title, value)) in definitions.into_iter().enumerate() {
            let y = 210.0 - 38.0 * index as f64;
            let label = NSTextField::labelWithString(&NSString::from_str(title), mtm);
            label.setFrame(rect(Rect::new(24.0, y + 3.0, 126.0, 20.0)));
            backdrop.addSubview(&label);
            let field = NSTextField::textFieldWithString(&NSString::from_str(&value), mtm);
            field.setFrame(rect(Rect::new(154.0, y, 276.0, 24.0)));
            field.setUsesSingleLineMode(true);
            backdrop.addSubview(&field);
            fields.push(field);
        }
        let status = NSTextField::wrappingLabelWithString(
            &NSString::from_str("Example shortcut: Control+Shift+Space"),
            mtm,
        );
        status.setFrame(rect(Rect::new(24.0, 48.0, 406.0, 38.0)));
        status.setTextColor(Some(&NSColor::secondaryLabelColor()));
        backdrop.addSubview(&status);

        for (title, action, key, x) in [
            ("Cancel", sel!(cancelSettings:), "\u{1b}", 246.0),
            ("Save", sel!(saveSettings:), "\r", 342.0),
        ] {
            let button = unsafe {
                NSButton::buttonWithTitle_target_action(
                    &NSString::from_str(title),
                    Some(controller),
                    Some(action),
                    mtm,
                )
            };
            button.setBezelStyle(NSBezelStyle::Push);
            button.setFrame(rect(Rect::new(x, 12.0, 88.0, 30.0)));
            button.setKeyEquivalent(&NSString::from_str(key));
            backdrop.addSubview(&button);
        }
        for pair in fields.windows(2) {
            unsafe { pair[0].setNextKeyView(Some(&pair[1])) };
        }
        unsafe { fields[fields.len() - 1].setNextKeyView(Some(&fields[0])) };
        Self {
            window: panel,
            content: Retained::into_super(backdrop),
            fields,
            status,
        }
    }

    /// Puts the window on screen, whether or not macOS agreed to activate the app.
    pub fn present(&self) {
        self.window.center();
        self.window.makeKeyAndOrderFront(None);
        self.window.orderFrontRegardless();
        self.window.makeFirstResponder(Some(&self.fields[0]));
    }

    /// Runs the window until it is cancelled or a valid configuration is saved.
    pub fn run(&self, mtm: MainThreadMarker) -> Option<Config> {
        activate(mtm);
        let app = NSApplication::sharedApplication(mtm);
        self.present();
        loop {
            if app.runModalForWindow(&self.window) != SAVE_RESPONSE {
                self.window.orderOut(None);
                return None;
            }
            // Commit the active field editor before reading the form.
            self.window.makeFirstResponder(None);
            let text: Vec<_> = self
                .fields
                .iter()
                .map(|field| field.stringValue().to_string())
                .collect();
            let result = Config::from_fields(&text[0], &text[1], &text[2], &text[3])
                .and_then(|updated| crate::config::save(&updated).map(|()| updated));
            match result {
                Ok(updated) => {
                    self.window.orderOut(None);
                    return Some(updated);
                }
                Err(error) => {
                    self.status.setStringValue(&NSString::from_str(&error));
                    self.window.makeFirstResponder(Some(&self.fields[0]));
                }
            }
        }
    }
}

pub fn request_permissions() {
    if unsafe { AXIsProcessTrusted() } {
        CGRequestListenEventAccess();
        return;
    }
    let Some(yes) = (unsafe { kCFBooleanTrue }) else {
        return;
    };
    let options = CFDictionary::<_, CFBoolean>::from_slices(
        &[unsafe { kAXTrustedCheckOptionPrompt }],
        &[yes],
    );
    unsafe { AXIsProcessTrustedWithOptions(Some(options.as_opaque())) };
}
