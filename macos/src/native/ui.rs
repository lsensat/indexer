use super::ffi::*;
use crate::{
    config::Config,
    hints::{Rect, badge_positions},
};
use std::{
    ffi::{CStr, CString},
    ptr,
};

const NONACTIVATING_PANEL: usize = 1 << 7;
const ALL_SPACES: usize = 1;
const FULL_SCREEN_AUXILIARY: usize = 1 << 8;
const STATUS_WINDOW_LEVEL: isize = 25;

struct Obj(Id);

impl Obj {
    fn new(class_name: &CStr) -> Self {
        unsafe { Self(msg!(class(class_name), c"new" => Id)) }
    }

    fn from_owned(object: Id) -> Option<Self> {
        (!object.is_null()).then(|| Self(object))
    }

    fn retain(object: Id) -> Option<Self> {
        Self::from_owned(unsafe { msg!(object, c"retain" => Id) })
    }

    fn get(&self) -> Id {
        self.0
    }
}

impl Drop for Obj {
    fn drop(&mut self) {
        unsafe { msg!(self.0, c"release" => ()) };
    }
}

fn ns(value: &str) -> Id {
    let utf8 = CString::new(value.replace('\0', "")).unwrap();
    unsafe { msg!(class(c"NSString"), c"stringWithUTF8String:" => Id, *const i8 => utf8.as_ptr()) }
}

fn text(field: Id) -> String {
    unsafe { string(msg!(field, c"stringValue" => Id).cast_const()).unwrap_or_default() }
}

pub struct Status {
    item: Obj,
    target: Obj,
}

impl Status {
    pub fn new(target_class: Id) -> Option<Self> {
        unsafe {
            let target = Obj::from_owned(msg!(target_class, c"new" => Id))?;
            let bar = msg!(class(c"NSStatusBar"), c"systemStatusBar" => Id);
            let item = Obj::retain(msg!(bar, c"statusItemWithLength:" => Id, f64 => -1.0))?;
            let button = msg!(item.get(), c"button" => Id);
            msg!(button, c"setTitle:" => (), Id => ns("Indexer"));
            let menu = Obj::new(c"NSMenu");
            for (label, action, equivalent) in [
                ("Show Hints", c"showIndexerHints:", ""),
                ("Settings…", c"openIndexerSettings:", ","),
                ("Enable Permissions…", c"enableIndexerPermissions:", ""),
                ("Quit Indexer", c"quitIndexer:", "q"),
            ] {
                let item = Obj::from_owned(msg!(msg!(class(c"NSMenuItem"), c"alloc" => Id),
                    c"initWithTitle:action:keyEquivalent:" => Id, Id => ns(label),
                    Sel => selector(action), Id => ns(equivalent)))?;
                msg!(item.get(), c"setTarget:" => (), Id => target.get());
                msg!(menu.get(), c"addItem:" => (), Id => item.get());
            }
            msg!(item.get(), c"setMenu:" => (), Id => menu.get());
            let workspace = msg!(class(c"NSWorkspace"), c"sharedWorkspace" => Id);
            let notifications = msg!(workspace, c"notificationCenter" => Id);
            msg!(notifications, c"addObserver:selector:name:object:" => (), Id => target.get(),
                Sel => selector(c"indexerApplicationChanged:"), Id => ns("NSWorkspaceDidActivateApplicationNotification"), Id => NIL);
            Some(Self { item, target })
        }
    }

    pub fn tooltip(&self, message: &str) {
        unsafe {
            let button = msg!(self.item.get(), c"button" => Id);
            msg!(button, c"setToolTip:" => (), Id => ns(message));
        }
    }
}

impl Drop for Status {
    fn drop(&mut self) {
        unsafe {
            let workspace = msg!(class(c"NSWorkspace"), c"sharedWorkspace" => Id);
            let notifications = msg!(workspace, c"notificationCenter" => Id);
            msg!(notifications, c"removeObserver:" => (), Id => self.target.get());
            let bar = msg!(class(c"NSStatusBar"), c"systemStatusBar" => Id);
            msg!(bar, c"removeStatusItem:" => (), Id => self.item.get());
        }
    }
}

pub fn alert(title: &str, message: &str) {
    unsafe {
        activate();
        let alert = Obj::new(c"NSAlert");
        msg!(alert.get(), c"setMessageText:" => (), Id => ns(title));
        msg!(alert.get(), c"setInformativeText:" => (), Id => ns(message));
        msg!(alert.get(), c"addButtonWithTitle:" => Id, Id => ns("OK"));
        msg!(alert.get(), c"runModal" => isize);
    }
}

unsafe fn activate() {
    unsafe {
        let app = msg!(class(c"NSApplication"), c"sharedApplication" => Id);
        msg!(app, c"activateIgnoringOtherApps:" => (), i8 => 1);
    }
}

pub fn edit_settings(config: &Config, target: Id) -> Option<Config> {
    const TITLED: usize = 1;
    const FULL_SIZE_CONTENT: usize = 1 << 15;
    const MENU_MATERIAL: isize = 5;
    const BLEND_BEHIND_WINDOW: isize = 0;
    const SAVE_RESPONSE: isize = 1000;

    unsafe {
        activate();
        let app = msg!(class(c"NSApplication"), c"sharedApplication" => Id);
        let frame = Rect::new(0.0, 0.0, 454.0, 255.0);
        let window = Obj::from_owned(msg!(
            msg!(class(c"NSPanel"), c"alloc" => Id),
            c"initWithContentRect:styleMask:backing:defer:" => Id,
            Rect => frame, usize => TITLED | FULL_SIZE_CONTENT, usize => 2, i8 => 0
        ))?;
        msg!(window.get(), c"setReleasedWhenClosed:" => (), i8 => 0);
        msg!(window.get(), c"setTitle:" => (), Id => ns("Indexer Settings"));
        msg!(window.get(), c"setTitlebarAppearsTransparent:" => (), i8 => 1);
        msg!(window.get(), c"setOpaque:" => (), i8 => 0);
        msg!(window.get(), c"setBackgroundColor:" => (), Id => msg!(class(c"NSColor"), c"clearColor" => Id));

        // Use the system menu material so macOS supplies its light and dark colors.
        let backdrop = Obj::from_owned(msg!(
            msg!(class(c"NSVisualEffectView"), c"alloc" => Id), c"initWithFrame:" => Id, Rect => frame
        ))?;
        msg!(backdrop.get(), c"setMaterial:" => (), isize => MENU_MATERIAL);
        msg!(backdrop.get(), c"setBlendingMode:" => (), isize => BLEND_BEHIND_WINDOW);
        msg!(window.get(), c"setContentView:" => (), Id => backdrop.get());
        let view = backdrop.get();

        let definitions = [
            ("Activate hints", config.activation.to_string()),
            ("Refresh hints", config.refresh.to_string()),
            ("Hint letters", config.alphabet.clone()),
        ];
        let mut fields = Vec::new();
        for (index, (title, value)) in definitions.into_iter().enumerate() {
            let y = 172.0 - 38.0 * index as f64;
            label(view, title, Rect::new(24.0, y + 3.0, 126.0, 20.0));
            let field =
                msg!(class(c"NSTextField"), c"textFieldWithString:" => Id, Id => ns(&value));
            msg!(field, c"setFrame:" => (), Rect => Rect::new(154.0, y, 276.0, 24.0));
            msg!(field, c"setUsesSingleLineMode:" => (), i8 => 1);
            msg!(field, c"setAccessibilityLabel:" => (), Id => ns(title));
            msg!(view, c"addSubview:" => (), Id => field);
            fields.push(field);
        }
        let status = label(
            view,
            "Example shortcut: Control+Shift+Space",
            Rect::new(24.0, 44.0, 406.0, 38.0),
        );
        msg!(status, c"setMaximumNumberOfLines:" => (), isize => 2);
        let muted = msg!(class(c"NSColor"), c"secondaryLabelColor" => Id);
        msg!(status, c"setTextColor:" => (), Id => muted);

        let cancel = settings_button(
            view,
            target,
            "Cancel",
            c"cancelIndexerSettings:",
            "\u{1b}",
            246.0,
        );
        let save = settings_button(view, target, "Save", c"saveIndexerSettings:", "\r", 342.0);
        for pair in fields
            .iter()
            .copied()
            .chain([cancel, save, fields[0]])
            .collect::<Vec<_>>()
            .windows(2)
        {
            msg!(pair[0], c"setNextKeyView:" => (), Id => pair[1]);
        }
        msg!(window.get(), c"setDefaultButtonCell:" => (), Id => msg!(save, c"cell" => Id));
        msg!(window.get(), c"center" => ());
        msg!(window.get(), c"makeFirstResponder:" => i8, Id => fields[0]);
        loop {
            let result = msg!(app, c"runModalForWindow:" => isize, Id => window.get());
            if result != SAVE_RESPONSE {
                msg!(window.get(), c"orderOut:" => (), Id => NIL);
                return None;
            }
            // Commit the active field editor before reading the form.
            msg!(window.get(), c"makeFirstResponder:" => i8, Id => NIL);
            let result = Config::from_fields(&text(fields[0]), &text(fields[1]), &text(fields[2]))
                .and_then(|updated| crate::config::save(&updated).map(|()| updated));
            match result {
                Ok(updated) => {
                    msg!(window.get(), c"orderOut:" => (), Id => NIL);
                    return Some(updated);
                }
                Err(error) => {
                    msg!(status, c"setStringValue:" => (), Id => ns(&error));
                    msg!(window.get(), c"makeFirstResponder:" => i8, Id => fields[0]);
                }
            }
        }
    }
}

unsafe fn label(view: Id, title: &str, frame: Rect) -> Id {
    unsafe {
        let control = msg!(class(c"NSTextField"), c"labelWithString:" => Id, Id => ns(title));
        msg!(control, c"setFrame:" => (), Rect => frame);
        msg!(view, c"addSubview:" => (), Id => control);
        control
    }
}

unsafe fn settings_button(
    view: Id,
    target: Id,
    title: &str,
    action: &CStr,
    key: &str,
    x: f64,
) -> Id {
    unsafe {
        let button = msg!(class(c"NSButton"), c"buttonWithTitle:target:action:" => Id,
            Id => ns(title), Id => target, Sel => selector(action));
        msg!(button, c"setBezelStyle:" => (), isize => 1);
        msg!(button, c"setFrame:" => (), Rect => Rect::new(x, 12.0, 88.0, 30.0));
        msg!(button, c"setKeyEquivalent:" => (), Id => ns(key));
        msg!(view, c"addSubview:" => (), Id => button);
        button
    }
}

pub fn request_permissions() {
    unsafe {
        if !AXIsProcessTrusted() {
            let key = kAXTrustedCheckOptionPrompt;
            let yes = kCFBooleanTrue;
            if let Some(options) = OwnedCf::from_create(CFDictionaryCreate(
                ptr::null(),
                &key,
                &yes,
                1,
                ptr::null(),
                ptr::null(),
            )) {
                AXIsProcessTrustedWithOptions(options.get());
            }
        } else {
            CGRequestListenEventAccess();
        }
    }
}

pub struct Overlay {
    panels: Vec<Obj>,
    fields: Vec<(usize, Id)>,
}

impl Overlay {
    pub fn show(targets: &[Rect], labels: &[String]) -> Self {
        let mut displays = [0; 32];
        let mut count = 0;
        let mut output = Self {
            panels: Vec::new(),
            fields: Vec::new(),
        };
        if unsafe {
            CGGetActiveDisplayList(displays.len() as u32, displays.as_mut_ptr(), &mut count)
        } != 0
        {
            return output;
        }
        let screens: Vec<_> = displays[..(count as usize).min(displays.len())]
            .iter()
            .map(|&display| unsafe { CGDisplayBounds(display) })
            .collect();
        let main_height = unsafe { CGDisplayBounds(CGMainDisplayID()).size.height };
        let mut groups = vec![Vec::new(); screens.len()];
        for (index, target) in targets.iter().enumerate() {
            if let Some((display, visible)) = screens
                .iter()
                .enumerate()
                .filter_map(|(display, &screen)| {
                    screen
                        .intersection(*target)
                        .map(|visible| (display, visible))
                })
                .max_by(|(_, a), (_, b)| a.area().total_cmp(&b.area()))
            {
                groups[display].push((index, visible));
            }
        }
        for (screen, group) in screens
            .into_iter()
            .zip(groups)
            .filter(|(_, group)| !group.is_empty())
        {
            let frame = Rect::new(
                screen.origin.x,
                main_height - screen.bottom(),
                screen.size.width,
                screen.size.height,
            );
            let Some(panel) = panel(frame) else { continue };
            let badges = badge_positions(
                screen,
                group.iter().map(|&(index, frame)| {
                    (frame, (labels[index].len() as f64 * 8.0 + 8.0).max(16.0))
                }),
            );
            unsafe {
                let content = msg!(panel.get(), c"contentView" => Id);
                for ((index, _), badge) in group.into_iter().zip(badges) {
                    let Some(badge) = badge else { continue };
                    if let Some(field) =
                        badge_field(content, badge.local_appkit(screen), &labels[index])
                    {
                        output.fields.push((index, field));
                    }
                }
                msg!(panel.get(), c"orderFrontRegardless" => ());
            }
            output.panels.push(panel);
        }
        output
    }

    pub fn show_matching(&self, selection: &crate::hints::Selection) {
        for &(index, field) in &self.fields {
            let hidden = !selection.accepts(&selection.labels[index]);
            unsafe {
                msg!(field, c"setHidden:" => (), i8 => i8::from(hidden));
            }
        }
    }

    pub fn len(&self) -> usize {
        self.fields.len()
    }

    pub fn shows_label(&self, index: usize) -> bool {
        self.fields.iter().any(|&(target, _)| target == index)
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        for panel in &self.panels {
            unsafe {
                msg!(panel.get(), c"orderOut:" => (), Id => NIL);
                msg!(panel.get(), c"close" => ());
            }
        }
    }
}

fn panel(frame: Rect) -> Option<Obj> {
    unsafe {
        let panel = Obj::from_owned(msg!(
            msg!(class(c"NSPanel"), c"alloc" => Id),
            c"initWithContentRect:styleMask:backing:defer:" => Id,
            Rect => frame, usize => NONACTIVATING_PANEL, usize => 2, i8 => 0
        ))?;
        msg!(panel.get(), c"setReleasedWhenClosed:" => (), i8 => 0);
        msg!(panel.get(), c"setHidesOnDeactivate:" => (), i8 => 0);
        msg!(panel.get(), c"setIgnoresMouseEvents:" => (), i8 => 1);
        msg!(panel.get(), c"setOpaque:" => (), i8 => 0);
        msg!(panel.get(), c"setHasShadow:" => (), i8 => 0);
        msg!(panel.get(), c"setBackgroundColor:" => (), Id => msg!(class(c"NSColor"), c"clearColor" => Id));
        msg!(panel.get(), c"setLevel:" => (), isize => STATUS_WINDOW_LEVEL);
        msg!(panel.get(), c"setCollectionBehavior:" => (), usize => ALL_SPACES | FULL_SCREEN_AUXILIARY);
        Some(panel)
    }
}

unsafe fn badge_field(view: Id, frame: Rect, label: &str) -> Option<Id> {
    unsafe {
        let field = Obj::from_owned(
            msg!(msg!(class(c"NSTextField"), c"alloc" => Id), c"initWithFrame:" => Id, Rect => frame),
        )?;
        let color = msg!(class(c"NSColor"), c"colorWithSRGBRed:green:blue:alpha:" => Id,
            f64 => 0.64, f64 => 0.95, f64 => 0.76, f64 => 1.0);
        let font = msg!(class(c"NSFont"), c"monospacedSystemFontOfSize:weight:" => Id, f64 => 12.0, f64 => 0.30);
        msg!(field.get(), c"setEditable:" => (), i8 => 0);
        msg!(field.get(), c"setSelectable:" => (), i8 => 0);
        msg!(field.get(), c"setBezeled:" => (), i8 => 0);
        msg!(field.get(), c"setBordered:" => (), i8 => 0);
        msg!(field.get(), c"setDrawsBackground:" => (), i8 => 1);
        msg!(field.get(), c"setBackgroundColor:" => (), Id => color);
        msg!(field.get(), c"setTextColor:" => (), Id => msg!(class(c"NSColor"), c"blackColor" => Id));
        msg!(field.get(), c"setFont:" => (), Id => font);
        msg!(field.get(), c"setAlignment:" => (), isize => 1);
        msg!(field.get(), c"setStringValue:" => (), Id => ns(label));
        let handle = field.get();
        msg!(view, c"addSubview:" => (), Id => handle);
        Some(handle)
    }
}
