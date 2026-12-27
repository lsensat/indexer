//! The global keyboard tap: shortcuts everywhere, and typed hint letters while hints show.

use crate::config::{Config, Key, MODIFIERS, SHIFT, Shortcut};
use objc2_core_foundation::{
    CFData, CFMachPort, CFRetained, CFRunLoop, CFRunLoopSource, CFRunLoopSourceContext, CFString,
    CFType, kCFRunLoopCommonModes,
};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement,
    CGEventTapProxy, CGEventType,
};
use std::{
    cell::RefCell,
    collections::{HashSet, VecDeque},
    ffi::c_void,
    ptr::{self, NonNull},
};

/// Key codes of the number row, in slot order: 1–9 then 0.
const DIGIT_KEYS: [u16; 10] = [18, 19, 20, 21, 23, 22, 26, 28, 25, 29];

const DISMISS_EVENTS: [CGEventType; 4] = [
    CGEventType::LeftMouseDown,
    CGEventType::RightMouseDown,
    CGEventType::ScrollWheel,
    CGEventType::OtherMouseDown,
];

#[derive(Clone, Copy)]
pub enum Command {
    Toggle,
    Launcher,
    Refresh,
    Dismiss,
    TapDisabled,
    Backspace,
    Letter(char),
    /// A number key that has an app or website assigned.
    App(usize),
}

#[derive(Default)]
struct Input {
    config: Config,
    active: bool,
    swallowed: HashSet<u16>,
    queue: VecDeque<Command>,
    action_source: Option<CFRetained<CFRunLoopSource>>,
    tap: Option<CFRetained<CFMachPort>>,
}

thread_local! {
    static INPUT: RefCell<Input> = RefCell::new(Input::default());
}

/// Runs `perform` on the main loop after the tap callback has returned.
pub fn install_action_source(perform: unsafe extern "C-unwind" fn(*mut c_void)) -> Option<()> {
    let mut context = CFRunLoopSourceContext {
        version: 0,
        info: ptr::null_mut(),
        retain: None,
        release: None,
        copyDescription: None,
        equal: None,
        hash: None,
        schedule: None,
        cancel: None,
        perform: Some(perform),
    };
    let source = unsafe { CFRunLoopSource::new(None, 0, &mut context) }?;
    CFRunLoop::main()?.add_source(Some(&source), unsafe { kCFRunLoopCommonModes });
    INPUT.with_borrow_mut(|state| state.action_source = Some(source));
    Some(())
}

pub struct Tap {
    port: CFRetained<CFMachPort>,
    source: CFRetained<CFRunLoopSource>,
}

impl Tap {
    pub fn install() -> Option<Self> {
        let mask = [CGEventType::KeyDown, CGEventType::KeyUp]
            .into_iter()
            .chain(DISMISS_EVENTS)
            .fold(0, |mask, event| mask | (1u64 << event.0));
        let port = unsafe {
            CGEvent::tap_create(
                CGEventTapLocation::SessionEventTap,
                CGEventTapPlacement::HeadInsertEventTap,
                CGEventTapOptions::Default,
                mask,
                Some(on_event),
                ptr::null_mut(),
            )
        }?;
        let source = CFMachPort::new_run_loop_source(None, Some(&port), 0)?;
        CFRunLoop::main()?.add_source(Some(&source), unsafe { kCFRunLoopCommonModes });
        CGEvent::tap_enable(&port, true);
        INPUT.with_borrow_mut(|state| state.tap = Some(port.clone()));
        Some(Self { port, source })
    }
}

impl Drop for Tap {
    fn drop(&mut self) {
        INPUT.with_borrow_mut(|state| state.tap = None);
        CGEvent::tap_enable(&self.port, false);
        if let Some(main) = CFRunLoop::main() {
            main.remove_source(Some(&self.source), unsafe { kCFRunLoopCommonModes });
        }
        self.port.invalidate();
    }
}

pub fn configure(config: Config) {
    INPUT.with_borrow_mut(|state| state.config = config);
}

pub fn active(active: bool) {
    INPUT.with_borrow_mut(|state| state.active = active);
}

pub fn next_command() -> Option<Command> {
    INPUT.with_borrow_mut(|state| state.queue.pop_front())
}

/// Queues a command for the main loop.
pub fn post(command: Command) {
    INPUT.with_borrow_mut(|state| wake(state, command));
}

fn wake(state: &mut Input, command: Command) {
    if let Some(source) = &state.action_source {
        state.queue.push_back(command);
        source.signal();
        if let Some(main) = CFRunLoop::main() {
            main.wake_up();
        }
    }
}

unsafe extern "C-unwind" fn on_event(
    _: CGEventTapProxy,
    kind: CGEventType,
    event: NonNull<CGEvent>,
    _: *mut c_void,
) -> *mut CGEvent {
    let pass = event.as_ptr();
    let swallow = ptr::null_mut();
    // SAFETY: the system keeps the event alive for the duration of the callback.
    let event = unsafe { event.as_ref() };
    INPUT.with_borrow_mut(|state| {
        if matches!(
            kind,
            CGEventType::TapDisabledByTimeout | CGEventType::TapDisabledByUserInput
        ) {
            if kind == CGEventType::TapDisabledByTimeout
                && let Some(tap) = &state.tap
            {
                CGEvent::tap_enable(tap, true);
            }
            state.swallowed.clear();
            state.active = false;
            let command = if kind == CGEventType::TapDisabledByUserInput {
                Command::TapDisabled
            } else {
                Command::Dismiss
            };
            wake(state, command);
            return pass;
        }
        if DISMISS_EVENTS.contains(&kind) {
            if state.active {
                state.active = false;
                wake(state, Command::Dismiss);
            }
            return pass;
        }

        let code =
            CGEvent::integer_value_field(Some(event), CGEventField::KeyboardEventKeycode) as u16;
        if kind == CGEventType::KeyUp {
            return if state.swallowed.remove(&code) {
                swallow
            } else {
                pass
            };
        }
        if kind != CGEventType::KeyDown {
            return pass;
        }
        if state.swallowed.contains(&code)
            && CGEvent::integer_value_field(Some(event), CGEventField::KeyboardEventAutorepeat) != 0
        {
            return swallow;
        }

        let modifiers = CGEvent::flags(Some(event)).0 & MODIFIERS;
        // The system hotkeys handle these; the tap must let them through.
        if matches_shortcut(state.config.activation, code, modifiers)
            || matches_shortcut(state.config.launcher, code, modifiers)
        {
            return pass;
        }
        let command = if !state.active {
            None
        } else if matches_shortcut(state.config.refresh, code, modifiers) {
            Some(Command::Refresh)
        } else if code == 53 {
            state.active = false;
            Some(Command::Dismiss)
        } else if modifiers & !SHIFT != 0 {
            // Command-Tab and other system shortcuts must keep working.
            state.active = false;
            wake(state, Command::Dismiss);
            None
        } else if code == 51 {
            Some(Command::Backspace)
        } else if let Some(slot) = DIGIT_KEYS.iter().position(|&key| key == code) {
            state.swallowed.insert(code);
            (!state.config.apps[slot].is_empty()).then(|| {
                state.active = false;
                Command::App(slot)
            })
        } else {
            let letter = hint_letter(event).filter(|&c| state.config.alphabet.contains(c));
            if letter.is_none() {
                state.swallowed.insert(code);
            }
            letter.map(Command::Letter)
        };
        if let Some(command) = command {
            state.swallowed.insert(code);
            wake(state, command);
        }
        if state.swallowed.contains(&code) {
            swallow
        } else {
            pass
        }
    })
}

fn matches_shortcut(shortcut: Shortcut, code: u16, modifiers: u64) -> bool {
    if shortcut.modifiers != modifiers {
        return false;
    }
    match shortcut.key {
        Key::Space => code == 49,
        Key::Tab => code == 48,
        Key::Return => code == 36 || code == 76,
        Key::Function(n) => [122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111]
            .get(usize::from(n).saturating_sub(1))
            .is_some_and(|&key| key == code),
        Key::Letter(expected) => base_letter(code) == Some(expected),
    }
}

fn hint_letter(event: &CGEvent) -> Option<char> {
    let mut units = [0; 8];
    let mut count = 0;
    unsafe {
        CGEvent::keyboard_get_unicode_string(
            Some(event),
            units.len() as _,
            &mut count,
            units.as_mut_ptr(),
        )
    };
    (count == 1).then(|| ascii_letter(units[0])).flatten()
}

fn ascii_letter(unit: u16) -> Option<char> {
    let key = u8::try_from(unit).ok()?;
    key.is_ascii_alphabetic()
        .then(|| char::from(key.to_ascii_uppercase()))
}

// The keyboard layout functions live in Carbon, which has no objc2 bindings.
#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    static kTISPropertyUnicodeKeyLayoutData: &'static CFString;
    fn TISCopyCurrentKeyboardLayoutInputSource() -> *mut CFType;
    fn TISCopyCurrentASCIICapableKeyboardLayoutInputSource() -> *mut CFType;
    fn TISGetInputSourceProperty(source: &CFType, key: &CFString) -> *const CFData;
    fn LMGetKbdType() -> u8;
    fn UCKeyTranslate(
        layout: *const u8,
        code: u16,
        action: u16,
        modifiers: u32,
        keyboard: u32,
        options: u32,
        dead_key: *mut u32,
        capacity: usize,
        length: *mut usize,
        units: *mut u16,
    ) -> i32;
}

/// The key code that triggers `key` in the current layout.
pub fn key_code(key: Key) -> Option<u16> {
    (0..128).find(|&code| matches_shortcut(Shortcut { modifiers: 0, key }, code, 0))
}

/// The letter printed on this key in the current layout.
fn base_letter(code: u16) -> Option<char> {
    let letter = |source: *mut CFType| {
        // SAFETY: a "copy" function hands over ownership of the input source.
        let source = unsafe { CFRetained::from_raw(NonNull::new(source)?) };
        let data = unsafe {
            TISGetInputSourceProperty(&source, kTISPropertyUnicodeKeyLayoutData).as_ref()
        }?;
        let layout = data.byte_ptr();
        if layout.is_null() {
            return None;
        }
        let (mut length, mut dead_key, mut units) = (0, 0, [0; 8]);
        let status = unsafe {
            UCKeyTranslate(
                layout,
                code,
                0,
                0,
                u32::from(LMGetKbdType()),
                1,
                &mut dead_key,
                units.len(),
                &mut length,
                units.as_mut_ptr(),
            )
        };
        Some(
            (status == 0 && length == 1)
                .then(|| ascii_letter(units[0]))
                .flatten(),
        )
    };
    // Layouts without Unicode data fall back to the ASCII one.
    letter(unsafe { TISCopyCurrentKeyboardLayoutInputSource() })
        .or_else(|| letter(unsafe { TISCopyCurrentASCIICapableKeyboardLayoutInputSource() }))
        .flatten()
}
