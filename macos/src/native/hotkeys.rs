//! The two global shortcuts, registered with the system. Unlike a keyboard tap this
//! needs no permission, so they work even before Accessibility is granted.

use super::input::{self, Command};
use crate::config::{COMMAND, CONTROL, Config, OPTION, SHIFT, Shortcut};
use std::{ffi::c_void, ptr};

const fn code(name: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*name)
}
const SIGNATURE: u32 = code(b"Indx");
const ACTIVATE: u32 = 1;
const LAUNCHER: u32 = 2;

#[repr(C)]
#[derive(Clone, Copy)]
struct HotKeyId {
    signature: u32,
    id: u32,
}

#[repr(C)]
struct EventType {
    class: u32,
    kind: u32,
}

type Handler = unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> i32;

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn GetApplicationEventTarget() -> *mut c_void;
    fn InstallEventHandler(
        target: *mut c_void,
        handler: Handler,
        count: usize,
        types: *const EventType,
        data: *mut c_void,
        installed: *mut *mut c_void,
    ) -> i32;
    fn GetEventParameter(
        event: *mut c_void,
        name: u32,
        kind: u32,
        actual_kind: *mut u32,
        size: usize,
        actual_size: *mut usize,
        value: *mut c_void,
    ) -> i32;
    fn RegisterEventHotKey(
        code: u32,
        modifiers: u32,
        id: HotKeyId,
        target: *mut c_void,
        options: u32,
        registered: *mut *mut c_void,
    ) -> i32;
    fn UnregisterEventHotKey(registered: *mut c_void) -> i32;
}

unsafe extern "C" fn pressed(_: *mut c_void, event: *mut c_void, _: *mut c_void) -> i32 {
    let mut key = HotKeyId {
        signature: 0,
        id: 0,
    };
    // SAFETY: the buffer is exactly the size of the requested value.
    let status = unsafe {
        GetEventParameter(
            event,
            code(b"----"),
            code(b"hkid"),
            ptr::null_mut(),
            size_of::<HotKeyId>(),
            ptr::null_mut(),
            (&raw mut key).cast(),
        )
    };
    if status == 0 && key.signature == SIGNATURE {
        input::post(if key.id == LAUNCHER {
            Command::Launcher
        } else {
            Command::Toggle
        });
    }
    0
}

/// Call once, before registering.
pub fn install_handler() -> bool {
    // "keyb" events of kind 5 are hotkey presses.
    let pressed_event = EventType {
        class: code(b"keyb"),
        kind: 5,
    };
    let mut installed = ptr::null_mut();
    unsafe {
        InstallEventHandler(
            GetApplicationEventTarget(),
            pressed,
            1,
            &pressed_event,
            ptr::null_mut(),
            &mut installed,
        ) == 0
    }
}

fn register(shortcut: Shortcut, id: u32) -> Option<*mut c_void> {
    let key = input::key_code(shortcut.key)?;
    // Carbon numbers the modifiers differently from Core Graphics.
    let modifiers = [
        (COMMAND, 1 << 8),
        (SHIFT, 1 << 9),
        (OPTION, 1 << 11),
        (CONTROL, 1 << 12),
    ]
    .into_iter()
    .filter(|&(flag, _)| shortcut.modifiers & flag != 0)
    .fold(0, |all, (_, carbon)| all | carbon);
    let mut registered = ptr::null_mut();
    let status = unsafe {
        RegisterEventHotKey(
            u32::from(key),
            modifiers,
            HotKeyId {
                signature: SIGNATURE,
                id,
            },
            GetApplicationEventTarget(),
            0,
            &mut registered,
        )
    };
    (status == 0).then_some(registered)
}

/// Registered shortcuts; dropping them releases the keys.
#[derive(Default)]
pub struct HotKeys {
    registered: Vec<*mut c_void>,
    /// Shortcuts another app already holds.
    pub refused: Vec<String>,
}

impl HotKeys {
    pub fn register(config: &Config) -> Self {
        let mut keys = Self::default();
        for (shortcut, id) in [(config.activation, ACTIVATE), (config.launcher, LAUNCHER)] {
            match register(shortcut, id) {
                Some(registered) => keys.registered.push(registered),
                None => keys.refused.push(shortcut.to_string()),
            }
        }
        keys
    }
}

impl Drop for HotKeys {
    fn drop(&mut self) {
        for &registered in &self.registered {
            unsafe { UnregisterEventHotKey(registered) };
        }
    }
}
