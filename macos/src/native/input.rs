use super::ffi::*;
use crate::config::{Config, Key, MODIFIERS, SHIFT, Shortcut};
use std::cell::RefCell;
use std::collections::{HashSet, VecDeque};
use std::ptr;

const KEY_DOWN: u32 = 10;
const KEY_UP: u32 = 11;
const TAP_TIMEOUT: u32 = 0xffff_fffe;
const TAP_USER_DISABLED: u32 = 0xffff_ffff;
const AUTO_REPEAT: u32 = 8;
const KEYCODE: u32 = 9;
const DISMISS_EVENTS: [u32; 4] = [1, 3, 22, 25];

#[derive(Clone, Copy)]
pub enum Command {
    Toggle,
    Refresh,
    Dismiss,
    TapDisabled,
    Backspace,
    Letter(char),
}

#[derive(Default)]
struct Input {
    config: Config,
    active: bool,
    muted: bool,
    swallowed: HashSet<u16>,
    queue: VecDeque<Command>,
    action_source: Option<Cf>,
    tap: Option<Cf>,
}

thread_local! {
    static INPUT: RefCell<Input> = RefCell::new(Input::default());
}

pub struct ActionSource(OwnedCf);

impl ActionSource {
    pub fn new(perform: unsafe extern "C" fn(Id)) -> Option<Self> {
        let mut context = SourceContext::new(perform);
        let source =
            unsafe { OwnedCf::from_create(CFRunLoopSourceCreate(ptr::null(), 0, &mut context)) }?;
        unsafe { CFRunLoopAddSource(CFRunLoopGetMain(), source.get(), kCFRunLoopCommonModes) };
        INPUT.with_borrow_mut(|state| state.action_source = Some(source.get()));
        Some(Self(source))
    }
}

impl Drop for ActionSource {
    fn drop(&mut self) {
        INPUT.with_borrow_mut(|state| state.action_source = None);
        unsafe { CFRunLoopRemoveSource(CFRunLoopGetMain(), self.0.get(), kCFRunLoopCommonModes) };
    }
}

pub struct Tap {
    port: OwnedCf,
    source: OwnedCf,
}

impl Tap {
    pub fn install() -> Option<Self> {
        let mask = [KEY_DOWN, KEY_UP]
            .into_iter()
            .chain(DISMISS_EVENTS)
            .fold(0, |mask, event| mask | (1u64 << event));
        let port = unsafe {
            // Session-level, at the beginning of the chain, with filtering enabled.
            OwnedCf::from_create(CGEventTapCreate(1, 0, 0, mask, on_event, NIL))
        }?;
        let source = unsafe {
            OwnedCf::from_create(CFMachPortCreateRunLoopSource(ptr::null(), port.get(), 0))
        }?;
        unsafe {
            CFRunLoopAddSource(CFRunLoopGetMain(), source.get(), kCFRunLoopCommonModes);
            CGEventTapEnable(port.get(), true);
        }
        INPUT.with_borrow_mut(|state| state.tap = Some(port.get()));
        Some(Self { port, source })
    }
}

impl Drop for Tap {
    fn drop(&mut self) {
        INPUT.with_borrow_mut(|state| state.tap = None);
        unsafe {
            CGEventTapEnable(self.port.get(), false);
            CFRunLoopRemoveSource(CFRunLoopGetMain(), self.source.get(), kCFRunLoopCommonModes);
            CFMachPortInvalidate(self.port.get());
        }
    }
}

pub fn configure(config: Config) {
    INPUT.with_borrow_mut(|state| state.config = config);
}

pub fn active(active: bool) {
    INPUT.with_borrow_mut(|state| state.active = active);
}

pub fn pause(paused: bool) {
    INPUT.with_borrow_mut(|state| state.muted = paused);
}

pub fn next_command() -> Option<Command> {
    INPUT.with_borrow_mut(|state| state.queue.pop_front())
}

fn wake(state: &mut Input, command: Command) {
    if let Some(source) = state.action_source {
        state.queue.push_back(command);
        unsafe {
            CFRunLoopSourceSignal(source);
            CFRunLoopWakeUp(CFRunLoopGetMain());
        }
    }
}

unsafe extern "C" fn on_event(_: Id, kind: u32, event: Event, _: Id) -> Event {
    INPUT.with_borrow_mut(|state| {
        if matches!(kind, TAP_TIMEOUT | TAP_USER_DISABLED) {
            if kind == TAP_TIMEOUT
                && let Some(tap) = state.tap
            {
                unsafe { CGEventTapEnable(tap, true) };
            }
            state.swallowed.clear();
            state.active = false;
            let command = if kind == TAP_USER_DISABLED {
                Command::TapDisabled
            } else {
                Command::Dismiss
            };
            wake(state, command);
            return event;
        }
        if event.is_null() {
            return event;
        }
        if DISMISS_EVENTS.contains(&kind) {
            if state.active {
                state.active = false;
                wake(state, Command::Dismiss);
            }
            return event;
        }

        let code = unsafe { CGEventGetIntegerValueField(event, KEYCODE) } as u16;
        if kind == KEY_UP {
            return if state.swallowed.remove(&code) {
                NIL
            } else {
                event
            };
        }
        if kind != KEY_DOWN || state.muted {
            return event;
        }
        if state.swallowed.contains(&code)
            && unsafe { CGEventGetIntegerValueField(event, AUTO_REPEAT) != 0 }
        {
            return NIL;
        }

        let modifiers = unsafe { CGEventGetFlags(event) } & MODIFIERS;
        let command = if matches_shortcut(state.config.activation, code, modifiers) {
            Some(Command::Toggle)
        } else if !state.active {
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
        } else {
            hint_letter(event)
                .filter(|letter| state.config.alphabet.contains(*letter))
                .map(Command::Letter)
                .or_else(|| {
                    state.swallowed.insert(code);
                    None
                })
        };
        if let Some(command) = command {
            state.swallowed.insert(code);
            wake(state, command);
        }
        if state.swallowed.contains(&code) {
            NIL
        } else {
            event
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

fn hint_letter(event: Event) -> Option<char> {
    let mut units = [0; 8];
    let mut count = 0;
    unsafe {
        CGEventKeyboardGetUnicodeString(event, units.len() as u64, &mut count, units.as_mut_ptr())
    };
    (count == 1).then(|| ascii_letter(units[0])).flatten()
}

fn ascii_letter(unit: u16) -> Option<char> {
    let key = u8::try_from(unit).ok()?;
    key.is_ascii_alphabetic()
        .then(|| char::from(key.to_ascii_uppercase()))
}

fn base_letter(code: u16) -> Option<char> {
    unsafe {
        let source = OwnedCf::from_create(TISCopyCurrentKeyboardLayoutInputSource())?;
        let data = TISGetInputSourceProperty(source.get(), kTISPropertyUnicodeKeyLayoutData);
        let fallback;
        let data = if data.is_null() {
            fallback = OwnedCf::from_create(TISCopyCurrentASCIICapableKeyboardLayoutInputSource())?;
            TISGetInputSourceProperty(fallback.get(), kTISPropertyUnicodeKeyLayoutData)
        } else {
            data
        };
        if data.is_null() {
            return None;
        }
        let layout = CFDataGetBytePtr(data);
        if layout.is_null() {
            return None;
        }
        let mut length = 0;
        let mut dead_key = 0;
        let mut units = [0; 8];
        let status = UCKeyTranslate(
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
        );
        (status == 0 && length == 1)
            .then(|| ascii_letter(units[0]))
            .flatten()
    }
}
