//! Reading and pressing the controls of the focused window through Accessibility.

use crate::hints::{Rect, is_supported_app};
use objc2_app_kit::NSWorkspace;
use objc2_application_services::{
    AXCopyMultipleAttributeOptions, AXError, AXUIElement, AXValue, AXValueType,
};
use objc2_core_foundation::{
    CFArray, CFBoolean, CFRetained, CFString, CFType, CGPoint, CGSize, kCFBooleanTrue,
};
use std::{
    collections::HashSet,
    ffi::c_void,
    ptr::{self, NonNull},
    time::{Duration, Instant},
};

const MAX_TARGETS: usize = 180;
const MAX_NODES: usize = 1_800;
const MAX_CHILDREN: usize = 1_000;
const MAX_SCAN_TIME: Duration = Duration::from_millis(650);

fn front_app() -> Option<(i32, String)> {
    let app = NSWorkspace::sharedWorkspace().frontmostApplication()?;
    let pid = app.processIdentifier();
    let bundle = app.bundleIdentifier()?.to_string();
    (pid > 0).then_some((pid, bundle))
}

pub struct Window {
    app: CFRetained<AXUIElement>,
    element: CFRetained<AXUIElement>,
    pub bounds: Rect,
    pid: i32,
}

impl Window {
    pub fn foreground() -> Result<Self, &'static str> {
        let (pid, bundle) = front_app().ok_or("No frontmost application was found.")?;
        if !is_supported_app(&bundle) {
            return Err("Switch to Finder, Safari, or Brave to use hints.");
        }
        let app = unsafe { AXUIElement::new_application(pid) };
        unsafe { app.set_messaging_timeout(0.10) };
        if bundle.starts_with("com.brave.Browser") {
            // Chromium builds the web accessibility tree on demand for assistive clients.
            let key = CFString::from_static_str("AXEnhancedUserInterface");
            let enabled = attribute(&app, "AXEnhancedUserInterface")
                .and_then(|value| value.downcast_ref::<CFBoolean>().map(CFBoolean::value))
                .unwrap_or(false);
            if !enabled && let Some(yes) = unsafe { kCFBooleanTrue } {
                unsafe { app.set_attribute_value(&key, yes) };
            }
        }
        let element =
            focused_window(&app).ok_or("Open a window in Finder, Safari, or Brave first.")?;
        let bounds =
            element_bounds(&element).ok_or("The current window did not expose its location.")?;
        Ok(Self {
            app,
            element,
            bounds,
            pid,
        })
    }

    pub fn still_focused(&self) -> bool {
        front_app().is_some_and(|(pid, _)| pid == self.pid)
            && focused_window(&self.app).is_some_and(|window| window == self.element)
    }

    pub fn targets(&self) -> Vec<Target> {
        let names = ["AXRole", "AXPosition", "AXSize", "AXEnabled"].map(CFString::from_static_str);
        let names = CFArray::from_retained_objects(&names);
        let start = Instant::now();
        let mut stack = vec![(self.element.clone(), self.bounds, 0)];
        let mut result: Vec<Target> = Vec::new();
        let mut rectangles = HashSet::new();

        for _ in 0..MAX_NODES {
            if result.len() >= MAX_TARGETS || start.elapsed() >= MAX_SCAN_TIME {
                break;
            }
            let Some((element, clip, depth)) = stack.pop() else {
                break;
            };
            let mut values: *const CFArray = ptr::null();
            let status = unsafe {
                element.copy_multiple_attribute_values(
                    names.as_opaque(),
                    AXCopyMultipleAttributeOptions(0),
                    NonNull::from(&mut values),
                )
            };
            let Some(values) = (status == AXError::Success)
                .then(|| unsafe { adopt(values) })
                .flatten()
            else {
                continue;
            };
            let values = items(&values);
            let role = values.first().and_then(|value| string(value));
            let role = role.as_deref().unwrap_or_default();
            if matches!(role, "AXMenuBar" | "AXMenuBarItem" | "AXTitleBar") {
                continue;
            }
            let frame = frame(values.get(1).map(|v| &**v), values.get(2).map(|v| &**v));
            let enabled = values
                .get(3)
                .and_then(|value| value.downcast_ref::<CFBoolean>())
                .is_none_or(CFBoolean::value);
            let visible_frame = frame.and_then(|frame| frame.intersection(clip));
            if let Some(bounds) = visible_frame
                && enabled
                && let Some(action) = control_action(&element, role)
            {
                let key = [
                    bounds.origin.x,
                    bounds.origin.y,
                    bounds.size.width,
                    bounds.size.height,
                ]
                .map(|px| px.round() as i32);
                if rectangles.insert(key) {
                    result.push(Target {
                        element: element.clone(),
                        bounds,
                        action,
                    });
                    if matches!(
                        role,
                        "AXButton" | "AXLink" | "AXTextField" | "AXCheckBox" | "AXRadioButton"
                    ) {
                        continue;
                    }
                }
            }

            let next_clip = if matches!(role, "AXScrollArea" | "AXList" | "AXTable" | "AXOutline")
                && frame.is_some()
            {
                let Some(bounds) = visible_frame else {
                    continue;
                };
                bounds
            } else {
                clip
            };
            if depth >= 38 || matches!(role, "AXStaticText" | "AXHeading") {
                continue;
            }

            let children = attribute(&element, "AXVisibleChildren")
                .or_else(|| attribute(&element, "AXChildren"));
            if let Some(children) = children.and_then(|value| value.downcast::<CFArray>().ok()) {
                let branch: Vec<_> = items(&children)
                    .into_iter()
                    .take(MAX_CHILDREN)
                    .filter_map(|value| value.downcast::<AXUIElement>().ok())
                    .collect();
                for child in branch.into_iter().rev() {
                    stack.push((child, next_clip, depth + 1));
                }
            }
        }
        result.sort_by(|a, b| {
            (a.bounds.origin.y / 8.0)
                .floor()
                .total_cmp(&(b.bounds.origin.y / 8.0).floor())
                .then_with(|| a.bounds.origin.x.total_cmp(&b.bounds.origin.x))
        });
        result
    }
}

pub struct Target {
    element: CFRetained<AXUIElement>,
    pub bounds: Rect,
    action: Action,
}

#[derive(Clone, Copy)]
enum Action {
    Perform(&'static str),
    Set(&'static str),
}

impl Target {
    pub fn activate(&self) -> bool {
        let status = match self.action {
            Action::Perform(name) => unsafe {
                self.element
                    .perform_action(&CFString::from_static_str(name))
            },
            Action::Set(name) => {
                let Some(yes) = (unsafe { kCFBooleanTrue }) else {
                    return false;
                };
                unsafe {
                    self.element
                        .set_attribute_value(&CFString::from_static_str(name), yes)
                }
            }
        };
        status == AXError::Success
    }
}

fn control_action(element: &AXUIElement, role: &str) -> Option<Action> {
    let text_input = matches!(role, "AXTextField" | "AXTextArea" | "AXSearchField");
    let selectable = matches!(
        role,
        "AXRow" | "AXCell" | "AXIcon" | "AXImage" | "AXLayoutItem"
    );
    let menu = matches!(
        role,
        "AXPopUpButton" | "AXMenuButton" | "AXComboBox" | "AXMenuItem"
    );
    let control = matches!(
        role,
        "AXButton"
            | "AXCheckBox"
            | "AXRadioButton"
            | "AXLink"
            | "AXTab"
            | "AXToggle"
            | "AXDisclosureTriangle"
            | "AXSwitch"
            | "AXIncrementor"
    );
    if !(text_input || selectable || menu || control) {
        return None;
    }
    if text_input && settable(element, "AXFocused") {
        return Some(Action::Set("AXFocused"));
    }

    let mut names: *const CFArray = ptr::null();
    let status = unsafe { element.copy_action_names(NonNull::from(&mut names)) };
    let allowed: Vec<_> = (status == AXError::Success)
        .then(|| unsafe { adopt(names) })
        .flatten()
        .map(|names| {
            items(&names)
                .iter()
                .filter_map(|name| string(name))
                .collect()
        })
        .unwrap_or_default();
    for (name, supported) in [
        ("AXPress", true),
        ("AXOpen", selectable),
        ("AXPick", selectable || menu),
        ("AXShowMenu", menu),
    ] {
        if supported && allowed.iter().any(|action| action == name) {
            return Some(Action::Perform(name));
        }
    }
    if selectable && settable(element, "AXSelected") {
        return Some(Action::Set("AXSelected"));
    }
    if (text_input || matches!(role, "AXComboBox" | "AXTab")) && settable(element, "AXFocused") {
        return Some(Action::Set("AXFocused"));
    }
    None
}

fn settable(element: &AXUIElement, name: &'static str) -> bool {
    let mut supported = 0;
    let status = unsafe {
        element.is_attribute_settable(
            &CFString::from_static_str(name),
            NonNull::from(&mut supported),
        )
    };
    status == AXError::Success && supported != 0
}

/// Takes ownership of a value returned by a Core Foundation "copy" function.
unsafe fn adopt<T: objc2_core_foundation::Type>(value: *const T) -> Option<CFRetained<T>> {
    NonNull::new(value.cast_mut()).map(|value| unsafe { CFRetained::from_raw(value) })
}

fn items(array: &CFArray) -> Vec<CFRetained<CFType>> {
    // SAFETY: Accessibility arrays hold Core Foundation objects.
    unsafe { array.cast_unchecked::<CFType>() }.to_vec()
}

fn string(value: &CFType) -> Option<String> {
    value.downcast_ref::<CFString>().map(ToString::to_string)
}

fn attribute(element: &AXUIElement, name: &'static str) -> Option<CFRetained<CFType>> {
    let mut value: *const CFType = ptr::null();
    let status = unsafe {
        element.copy_attribute_value(&CFString::from_static_str(name), NonNull::from(&mut value))
    };
    (status == AXError::Success)
        .then(|| unsafe { adopt(value) })
        .flatten()
}

fn focused_window(app: &AXUIElement) -> Option<CFRetained<AXUIElement>> {
    attribute(app, "AXFocusedWindow")
        .or_else(|| attribute(app, "AXMainWindow"))
        .and_then(|window| window.downcast::<AXUIElement>().ok())
}

fn ax_value<T>(value: &CFType, kind: AXValueType, result: &mut T) -> bool {
    value.downcast_ref::<AXValue>().is_some_and(|value| {
        // SAFETY: each caller passes the type that matches `kind`.
        unsafe { value.value(kind, NonNull::from(result).cast::<c_void>()) }
    })
}

fn frame(position: Option<&CFType>, dimensions: Option<&CFType>) -> Option<Rect> {
    let mut origin = CGPoint::default();
    let mut size = CGSize::default();
    (ax_value(position?, AXValueType::CGPoint, &mut origin)
        && ax_value(dimensions?, AXValueType::CGSize, &mut size)
        && origin.x.is_finite()
        && origin.y.is_finite()
        && size.width.is_finite()
        && size.height.is_finite()
        && size.width > 1.0
        && size.height > 1.0)
        .then(|| Rect::new(origin.x, origin.y, size.width, size.height))
}

fn element_bounds(element: &AXUIElement) -> Option<Rect> {
    let position = attribute(element, "AXPosition")?;
    let size = attribute(element, "AXSize")?;
    frame(Some(&position), Some(&size))
}
