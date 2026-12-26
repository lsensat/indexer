use crate::hints::{Point, Rect};
use std::ffi::{CStr, c_char, c_void};
use std::{marker::PhantomData, ptr, rc::Rc};

pub type Id = *mut c_void;
pub type Sel = *const c_void;
pub type Cf = *const c_void;
pub type Event = *mut c_void;
pub type AxError = i32;

pub const NIL: Id = ptr::null_mut();
pub const UTF8: u32 = 0x0800_0100;

#[cfg_attr(target_os = "macos", link(name = "objc"))]
unsafe extern "C" {
    pub fn objc_getClass(name: *const c_char) -> Id;
    fn sel_registerName(name: *const c_char) -> Sel;
    pub fn objc_msgSend();
    pub fn objc_allocateClassPair(parent: Id, name: *const c_char, additional: usize) -> Id;
    pub fn objc_registerClassPair(class: Id);
    pub fn class_addMethod(
        class: Id,
        selector: Sel,
        implementation: *const c_void,
        types: *const c_char,
    ) -> i8;
    fn objc_autoreleasePoolPush() -> Id;
    fn objc_autoreleasePoolPop(pool: Id);
}

pub fn class(name: &CStr) -> Id {
    unsafe { objc_getClass(name.as_ptr()) }
}

pub fn selector(name: &CStr) -> Sel {
    unsafe { sel_registerName(name.as_ptr()) }
}

// Every call declares the Objective-C method's exact scalar and argument ABI.
macro_rules! msg {
    ($obj:expr, $selector:expr => $return:ty $(, $type:ty => $value:expr )* $(,)?) => {{
        let send: unsafe extern "C" fn($crate::native::ffi::Id, $crate::native::ffi::Sel $(, $type)*) -> $return =
            std::mem::transmute($crate::native::ffi::objc_msgSend as unsafe extern "C" fn());
        send($obj, $crate::native::ffi::selector($selector), $($value),*)
    }};
}
pub(crate) use msg;

pub struct Pool(Id);

impl Pool {
    pub fn new() -> Self {
        Self(unsafe { objc_autoreleasePoolPush() })
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        unsafe { objc_autoreleasePoolPop(self.0) };
    }
}

#[repr(C)]
pub struct SourceContext {
    pub version: isize,
    pub info: *mut c_void,
    pub retain: Option<unsafe extern "C" fn(Cf) -> Cf>,
    pub release: Option<unsafe extern "C" fn(Cf)>,
    pub copy_description: Option<unsafe extern "C" fn(Cf) -> Cf>,
    pub equal: Option<unsafe extern "C" fn(Cf, Cf) -> u8>,
    pub hash: Option<unsafe extern "C" fn(Cf) -> usize>,
    pub schedule: Option<unsafe extern "C" fn(*mut c_void, Cf, Cf)>,
    pub cancel: Option<unsafe extern "C" fn(*mut c_void, Cf, Cf)>,
    pub perform: Option<unsafe extern "C" fn(*mut c_void)>,
}

impl SourceContext {
    pub const fn new(perform: unsafe extern "C" fn(*mut c_void)) -> Self {
        Self {
            version: 0,
            info: ptr::null_mut(),
            retain: None,
            release: None,
            copy_description: None,
            equal: None,
            hash: None,
            schedule: None,
            cancel: None,
            perform: Some(perform),
        }
    }
}

#[cfg_attr(target_os = "macos", link(name = "CoreFoundation", kind = "framework"))]
unsafe extern "C" {
    pub static kCFRunLoopCommonModes: Cf;
    pub static kCFBooleanTrue: Cf;
    pub fn CFRetain(obj: Cf) -> Cf;
    pub fn CFRelease(obj: Cf);
    pub fn CFEqual(left: Cf, right: Cf) -> u8;
    pub fn CFGetTypeID(obj: Cf) -> usize;
    pub fn CFArrayGetTypeID() -> usize;
    pub fn CFBooleanGetTypeID() -> usize;
    pub fn CFBooleanGetValue(obj: Cf) -> u8;
    pub fn CFStringGetTypeID() -> usize;
    pub fn CFStringGetLength(value: Cf) -> isize;
    pub fn CFStringGetMaximumSizeForEncoding(length: isize, encoding: u32) -> isize;
    pub fn CFStringCreateWithCString(allocator: Cf, value: *const c_char, encoding: u32) -> Cf;
    pub fn CFStringGetCString(value: Cf, buffer: *mut c_char, capacity: isize, encoding: u32)
    -> u8;
    pub fn CFArrayCreate(allocator: Cf, values: *const Cf, count: isize, callbacks: Cf) -> Cf;
    pub fn CFArrayGetCount(array: Cf) -> isize;
    pub fn CFArrayGetValueAtIndex(array: Cf, index: isize) -> Cf;
    pub fn CFDictionaryCreate(
        allocator: Cf,
        keys: *const Cf,
        values: *const Cf,
        count: isize,
        key_callbacks: Cf,
        value_callbacks: Cf,
    ) -> Cf;
    pub fn CFDataGetBytePtr(data: Cf) -> *const u8;
    pub fn CFMachPortCreateRunLoopSource(allocator: Cf, port: Cf, order: isize) -> Cf;
    pub fn CFMachPortInvalidate(port: Cf);
    pub fn CFRunLoopGetMain() -> Cf;
    pub fn CFRunLoopAddSource(run_loop: Cf, source: Cf, mode: Cf);
    pub fn CFRunLoopRemoveSource(run_loop: Cf, source: Cf, mode: Cf);
    pub fn CFRunLoopSourceCreate(allocator: Cf, order: isize, context: *mut SourceContext) -> Cf;
    pub fn CFRunLoopSourceSignal(source: Cf);
    pub fn CFRunLoopWakeUp(run_loop: Cf);
}

#[cfg_attr(
    target_os = "macos",
    link(name = "ApplicationServices", kind = "framework")
)]
unsafe extern "C" {
    pub static kAXTrustedCheckOptionPrompt: Cf;
    pub fn AXIsProcessTrusted() -> bool;
    pub fn AXIsProcessTrustedWithOptions(options: Cf) -> bool;
    pub fn AXUIElementCreateApplication(pid: i32) -> Cf;
    pub fn AXUIElementGetTypeID() -> usize;
    pub fn AXUIElementSetMessagingTimeout(element: Cf, seconds: f32) -> AxError;
    pub fn AXUIElementCopyAttributeValue(element: Cf, attribute: Cf, result: *mut Cf) -> AxError;
    pub fn AXUIElementCopyMultipleAttributeValues(
        element: Cf,
        attributes: Cf,
        options: u32,
        result: *mut Cf,
    ) -> AxError;
    pub fn AXUIElementCopyActionNames(element: Cf, result: *mut Cf) -> AxError;
    pub fn AXUIElementIsAttributeSettable(element: Cf, attribute: Cf, result: *mut u8) -> AxError;
    pub fn AXUIElementSetAttributeValue(element: Cf, attribute: Cf, value: Cf) -> AxError;
    pub fn AXUIElementPerformAction(element: Cf, action: Cf) -> AxError;
    pub fn AXValueGetTypeID() -> usize;
    pub fn AXValueGetValue(value: Cf, kind: u32, result: *mut c_void) -> bool;
}

pub type TapCallback = unsafe extern "C" fn(Id, u32, Event, Id) -> Event;

#[cfg_attr(target_os = "macos", link(name = "CoreGraphics", kind = "framework"))]
unsafe extern "C" {
    pub fn CGDisplayBounds(display: u32) -> Rect;
    pub fn CGMainDisplayID() -> u32;
    pub fn CGGetActiveDisplayList(max: u32, displays: *mut u32, count: *mut u32) -> i32;
    pub fn CGEventTapCreate(
        location: u32,
        placement: u32,
        options: u32,
        mask: u64,
        callback: TapCallback,
        info: Id,
    ) -> Cf;
    pub fn CGEventTapEnable(tap: Cf, enable: bool);
    pub fn CGEventGetIntegerValueField(event: Event, field: u32) -> i64;
    pub fn CGEventGetFlags(event: Event) -> u64;
    pub fn CGEventKeyboardGetUnicodeString(
        event: Event,
        capacity: u64,
        length: *mut u64,
        units: *mut u16,
    );
    pub fn CGRequestListenEventAccess() -> bool;
}

#[cfg_attr(target_os = "macos", link(name = "Carbon", kind = "framework"))]
unsafe extern "C" {
    pub static kTISPropertyUnicodeKeyLayoutData: Cf;
    pub fn TISCopyCurrentKeyboardLayoutInputSource() -> Cf;
    pub fn TISCopyCurrentASCIICapableKeyboardLayoutInputSource() -> Cf;
    pub fn TISGetInputSourceProperty(source: Cf, property: Cf) -> Cf;
    pub fn LMGetKbdType() -> u8;
    pub fn UCKeyTranslate(
        layout: *const u8,
        code: u16,
        action: u16,
        modifiers: u32,
        keyboard_type: u32,
        options: u32,
        dead_key: *mut u32,
        capacity: usize,
        length: *mut usize,
        units: *mut u16,
    ) -> i32;
}

pub struct OwnedCf(Cf, PhantomData<Rc<()>>);

impl OwnedCf {
    pub unsafe fn from_create(value: Cf) -> Option<Self> {
        (!value.is_null()).then(|| Self(value, PhantomData))
    }

    pub unsafe fn retain(value: Cf) -> Option<Self> {
        if value.is_null() {
            return None;
        }
        unsafe { Self::from_create(CFRetain(value)) }
    }

    pub fn get(&self) -> Cf {
        self.0
    }

    pub fn string(value: &CStr) -> Self {
        unsafe { Self::from_create(CFStringCreateWithCString(ptr::null(), value.as_ptr(), UTF8)) }
            .expect("static Core Foundation string")
    }
}

impl Drop for OwnedCf {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) };
    }
}

pub fn string(value: Cf) -> Option<String> {
    unsafe {
        if value.is_null() || CFGetTypeID(value) != CFStringGetTypeID() {
            return None;
        }
        let length = CFStringGetMaximumSizeForEncoding(CFStringGetLength(value), UTF8) + 1;
        if !(1..=16_384).contains(&length) {
            return None;
        }
        let mut buffer = vec![0u8; length as usize];
        if CFStringGetCString(value, buffer.as_mut_ptr().cast(), length, UTF8) == 0 {
            return None;
        }
        Some(
            CStr::from_ptr(buffer.as_ptr().cast())
                .to_string_lossy()
                .into_owned(),
        )
    }
}

pub fn array(value: Cf) -> impl Iterator<Item = Cf> {
    let count = unsafe {
        if !value.is_null() && CFGetTypeID(value) == CFArrayGetTypeID() {
            CFArrayGetCount(value)
        } else {
            0
        }
    };
    (0..count).map(move |index| unsafe { CFArrayGetValueAtIndex(value, index) })
}

pub fn point(value: Cf) -> Option<Point> {
    let mut point = Point::default();
    ax_value(value, 1, &mut point).then_some(point)
}

pub fn size(value: Cf) -> Option<crate::hints::Size> {
    let mut size = crate::hints::Size::default();
    ax_value(value, 2, &mut size).then_some(size)
}

fn ax_value<T>(value: Cf, kind: u32, result: &mut T) -> bool {
    unsafe {
        !value.is_null()
            && CFGetTypeID(value) == AXValueGetTypeID()
            && AXValueGetValue(value, kind, (result as *mut T).cast())
    }
}
