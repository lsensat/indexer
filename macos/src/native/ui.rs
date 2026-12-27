//! The menu bar item, the settings window, alerts and permission prompts.

use super::Controller;

use objc2::{MainThreadMarker, MainThreadOnly, rc::Retained, runtime::Sel, sel};
use objc2_app_kit::{
    NSAlert, NSApplication, NSImage, NSMenu, NSMenuItem, NSStatusBar, NSStatusItem,
    NSVariableStatusItemLength,
};
use objc2_application_services::{
    AXIsProcessTrusted, AXIsProcessTrustedWithOptions, kAXTrustedCheckOptionPrompt,
};
use objc2_core_foundation::{CFBoolean, CFDictionary, kCFBooleanTrue};
use objc2_core_graphics::CGRequestListenEventAccess;
use objc2_foundation::NSString;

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
pub fn activate(mtm: MainThreadMarker) {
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
