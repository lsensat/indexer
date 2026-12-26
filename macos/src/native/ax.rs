use super::ffi::*;
use crate::hints::{Rect, is_supported_app};
use std::collections::HashSet;
use std::ffi::CStr;
use std::ptr;
use std::time::{Duration, Instant};

const MAX_TARGETS: usize = 180;
const MAX_NODES: usize = 1_800;
const MAX_CHILDREN: usize = 1_000;
const MAX_SCAN_TIME: Duration = Duration::from_millis(650);

pub struct FrontApp {
    pub pid: i32,
    pub bundle: String,
}

pub fn front_app() -> Option<FrontApp> {
    unsafe {
        let workspace = msg!(class(c"NSWorkspace"), c"sharedWorkspace" => Id);
        let app = msg!(workspace, c"frontmostApplication" => Id);
        let bundle = msg!(app, c"bundleIdentifier" => Id);
        let pid = msg!(app, c"processIdentifier" => i32);
        if pid <= 0 {
            return None;
        }
        let bundle = string(bundle.cast_const())?;
        Some(FrontApp { pid, bundle })
    }
}

pub struct Window {
    app: OwnedCf,
    element: OwnedCf,
    pub bounds: Rect,
    pub pid: i32,
}

impl Window {
    pub fn foreground() -> Result<Self, &'static str> {
        let front = front_app().ok_or("No frontmost application was found.")?;
        if !is_supported_app(&front.bundle) {
            return Err("Switch to Finder, Safari, or Brave to use hints.");
        }
        let app = unsafe { OwnedCf::from_create(AXUIElementCreateApplication(front.pid)) }
            .ok_or("Could not read the frontmost application.")?;
        unsafe { AXUIElementSetMessagingTimeout(app.get(), 0.10) };
        if front.bundle.starts_with("com.brave.Browser") {
            // Chromium builds the web accessibility tree on demand for assistive clients.
            let key = OwnedCf::string(c"AXEnhancedUserInterface");
            let enabled =
                attribute(app.get(), c"AXEnhancedUserInterface").is_some_and(|value| unsafe {
                    CFGetTypeID(value.get()) == CFBooleanGetTypeID()
                        && CFBooleanGetValue(value.get()) != 0
                });
            if !enabled {
                unsafe { AXUIElementSetAttributeValue(app.get(), key.get(), kCFBooleanTrue) };
            }
        }
        let element =
            focused_window(app.get()).ok_or("Open a window in Finder, Safari, or Brave first.")?;
        let bounds = element_bounds(element.get())
            .ok_or("The current window did not expose its location.")?;
        Ok(Self {
            app,
            element,
            bounds,
            pid: front.pid,
        })
    }

    pub fn still_focused(&self) -> bool {
        front_app().is_some_and(|app| app.pid == self.pid)
            && focused_window(self.app.get())
                .is_some_and(|window| unsafe { CFEqual(window.get(), self.element.get()) != 0 })
    }

    pub fn targets(&self) -> Vec<Target> {
        let role_and_frame = Names::new([c"AXRole", c"AXPosition", c"AXSize", c"AXEnabled"]);
        let children = OwnedCf::string(c"AXChildren");
        let visible = OwnedCf::string(c"AXVisibleChildren");
        let start = Instant::now();
        let mut stack = Vec::new();
        let mut result = Vec::new();
        let mut rectangles = HashSet::new();
        if let Some(window) = unsafe { OwnedCf::retain(self.element.get()) } {
            stack.push((window, self.bounds, 0));
        }

        for _ in 0..MAX_NODES {
            if result.len() >= MAX_TARGETS || start.elapsed() >= MAX_SCAN_TIME {
                break;
            }
            let Some((element, clip, depth)) = stack.pop() else {
                break;
            };
            let Some(values) = role_and_frame.read(element.get()) else {
                continue;
            };
            let mut attrs = array(values.get());
            let role = attrs.next().and_then(string).unwrap_or_default();
            if matches!(role.as_str(), "AXMenuBar" | "AXMenuBarItem" | "AXTitleBar") {
                continue;
            }
            let frame = attributes_frame(attrs.next(), attrs.next());
            let enabled = attrs.next().is_none_or(|value| unsafe {
                CFGetTypeID(value) != CFBooleanGetTypeID() || CFBooleanGetValue(value) != 0
            });
            let role = role.as_str();
            let visible_frame = frame.and_then(|frame| frame.intersection(clip));
            if let Some(bounds) = visible_frame
                && enabled
                && let Some(action) = control_action(element.get(), role)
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
                        element: unsafe { OwnedCf::retain(element.get()) }.unwrap(),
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

            let descendants = direct_children(element.get(), visible.get())
                .or_else(|| direct_children(element.get(), children.get()));
            if let Some(descendants) = descendants {
                let branch: Vec<_> = array(descendants.get())
                    .take(MAX_CHILDREN)
                    .filter(|&value| unsafe { CFGetTypeID(value) == AXUIElementGetTypeID() })
                    .filter_map(|value| unsafe { OwnedCf::retain(value) })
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
    element: OwnedCf,
    pub bounds: Rect,
    action: Action,
}

#[derive(Clone, Copy)]
enum Action {
    Perform(&'static CStr),
    Set(&'static CStr),
}

impl Target {
    pub fn activate(&self) -> bool {
        unsafe {
            let status = match self.action {
                Action::Perform(name) => {
                    AXUIElementPerformAction(self.element.get(), OwnedCf::string(name).get())
                }
                Action::Set(name) => AXUIElementSetAttributeValue(
                    self.element.get(),
                    OwnedCf::string(name).get(),
                    kCFBooleanTrue,
                ),
            };
            status == 0
        }
    }
}

fn control_action(element: Cf, role: &str) -> Option<Action> {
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
    if text_input && settable(element, c"AXFocused") {
        return Some(Action::Set(c"AXFocused"));
    }

    let names = copied(|out| unsafe { AXUIElementCopyActionNames(element, out) });
    let allowed = names
        .as_ref()
        .map(|names| array(names.get()).filter_map(string).collect::<Vec<_>>())
        .unwrap_or_default();
    for (name, supported) in [
        (c"AXPress", true),
        (c"AXOpen", selectable),
        (c"AXPick", selectable || menu),
        (c"AXShowMenu", menu),
    ] {
        if supported
            && allowed
                .iter()
                .any(|change| change.as_bytes() == name.to_bytes())
        {
            return Some(Action::Perform(name));
        }
    }
    if selectable && settable(element, c"AXSelected") {
        return Some(Action::Set(c"AXSelected"));
    }
    if (text_input || matches!(role, "AXComboBox" | "AXTab")) && settable(element, c"AXFocused") {
        return Some(Action::Set(c"AXFocused"));
    }
    None
}

fn settable(element: Cf, name: &CStr) -> bool {
    let mut supported = 0;
    unsafe {
        AXUIElementIsAttributeSettable(element, OwnedCf::string(name).get(), &mut supported) == 0
            && supported != 0
    }
}

fn copied(get: impl FnOnce(*mut Cf) -> AxError) -> Option<OwnedCf> {
    let mut value = ptr::null();
    (get(&mut value) == 0)
        .then(|| unsafe { OwnedCf::from_create(value) })
        .flatten()
}

fn attribute(element: Cf, name: &CStr) -> Option<OwnedCf> {
    let key = OwnedCf::string(name);
    copied(|out| unsafe { AXUIElementCopyAttributeValue(element, key.get(), out) })
}

fn focused_window(app: Cf) -> Option<OwnedCf> {
    attribute(app, c"AXFocusedWindow").or_else(|| attribute(app, c"AXMainWindow"))
}

fn direct_children(element: Cf, key: Cf) -> Option<OwnedCf> {
    copied(|out| unsafe { AXUIElementCopyAttributeValue(element, key, out) })
}

fn attributes_frame(position: Option<Cf>, dimensions: Option<Cf>) -> Option<Rect> {
    let origin = position.and_then(point)?;
    let size = dimensions.and_then(size)?;
    (origin.x.is_finite()
        && origin.y.is_finite()
        && size.width.is_finite()
        && size.height.is_finite()
        && size.width > 1.0
        && size.height > 1.0)
        .then_some(Rect { origin, size })
}

fn element_bounds(element: Cf) -> Option<Rect> {
    let position = attribute(element, c"AXPosition")?;
    let size = attribute(element, c"AXSize")?;
    attributes_frame(Some(position.get()), Some(size.get()))
}

struct Names {
    values: OwnedCf,
    _members: Vec<OwnedCf>,
}

impl Names {
    fn new<const N: usize>(names: [&CStr; N]) -> Self {
        let members: Vec<_> = names.into_iter().map(OwnedCf::string).collect();
        let pointers: Vec<_> = members.iter().map(OwnedCf::get).collect();
        let values = unsafe {
            OwnedCf::from_create(CFArrayCreate(
                ptr::null(),
                pointers.as_ptr(),
                N as isize,
                ptr::null(),
            ))
        }
        .unwrap();
        Self {
            values,
            _members: members,
        }
    }

    fn read(&self, element: Cf) -> Option<OwnedCf> {
        copied(|out| unsafe {
            AXUIElementCopyMultipleAttributeValues(element, self.values.get(), 0, out)
        })
    }
}
