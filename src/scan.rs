use std::{
    collections::{HashSet, VecDeque},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread,
};
use windows::{
    Win32::{
        Foundation::{E_FAIL, HWND, LPARAM, POINT, RECT, WPARAM},
        Graphics::Dwm::{DWMWA_CAPTION_BUTTON_BOUNDS, DwmFlush, DwmGetWindowAttribute},
        System::{Com::*, Variant::VARIANT},
        UI::{
            Accessibility::*,
            HiDpi::GetDpiForWindow,
            WindowsAndMessaging::{
                GetForegroundWindow, GetWindowRect, HTCLOSE, HTMAXBUTTON, HTMINBUTTON, HTSYSMENU,
                PostMessageW, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_NCHITTEST,
            },
        },
    },
    core::Result,
};

pub const MAX_TARGETS: usize = 160;

#[derive(Clone, Copy)]
pub struct Visibility {
    pub menus: bool,
    pub window_buttons: bool,
}

pub enum Request {
    ClearViews,
    Scan {
        id: u64,
        window: isize,
        bounds: RECT,
        visibility: Visibility,
    },
    Act {
        id: u64,
        window: isize,
        index: usize,
        double_click: bool,
    },
}

pub enum Response {
    View {
        id: u64,
        targets: std::result::Result<Vec<RECT>, String>,
    },
    Action {
        id: u64,
        next: std::result::Result<bool, String>,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Action {
    Focus,
    Invoke,
    Expand,
    Select,
    Toggle,
}

struct Target {
    element: IUIAutomationElement,
    action: Action,
    bounds: RECT,
    name: String,
    role: UIA_CONTROLTYPE_ID,
    window_command: bool,
    refresh_after: bool,
}

pub fn start(owner: HWND) -> (Sender<Request>, Receiver<Response>, Arc<AtomicU64>) {
    let (send, requests) = mpsc::channel();
    let (replies, receive) = mpsc::channel();
    let ticket = Arc::new(AtomicU64::new(0));
    let active = Arc::clone(&ticket);
    let owner = owner.0 as isize;
    thread::spawn(move || unsafe {
        let initialized = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let automation =
            CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_INPROC_SERVER);
        let mut views = VecDeque::new();
        while let Ok(request) = requests.recv() {
            let response = match request {
                Request::ClearViews => {
                    views.clear();
                    continue;
                }
                Request::Scan {
                    id,
                    window,
                    bounds,
                    visibility,
                } => {
                    let hwnd = HWND(window as *mut _);
                    let targets = automation.as_ref().ok().and_then(|automation| {
                        (GetForegroundWindow() == hwnd)
                            .then(|| read_view(automation, hwnd, bounds, visibility).ok())
                            .flatten()
                    });
                    let targets = targets
                        .map(|targets| {
                            let rectangles = targets.iter().map(|target| target.bounds).collect();
                            views.push_back((id, window, targets));
                            if views.len() > 2 {
                                views.pop_front();
                            }
                            rectangles
                        })
                        .ok_or_else(|| "This view could not be read.".to_owned());
                    Response::View { id, targets }
                }
                Request::Act {
                    id,
                    window,
                    index,
                    double_click,
                } => {
                    let target = views
                        .iter()
                        .find(|view| view.0 == id && view.1 == window)
                        .and_then(|view| view.2.get(index));
                    let next = target
                        .and_then(|target| {
                            act(target, HWND(window as *mut _), &active, id, double_click).ok()
                        })
                        .ok_or_else(|| {
                            "That control changed or is unavailable. Try / for the click grid."
                                .to_owned()
                        });
                    Response::Action { id, next }
                }
            };
            if replies.send(response).is_err() {
                break;
            }
            let _ = PostMessageW(
                Some(HWND(owner as *mut _)),
                crate::SCAN_READY,
                WPARAM(0),
                LPARAM(0),
            );
        }
        drop(views);
        drop(automation);
        if initialized {
            CoUninitialize();
        }
    });
    (send, receive, ticket)
}

pub fn intersect(a: RECT, b: RECT) -> Option<RECT> {
    let rect = RECT {
        left: a.left.max(b.left),
        top: a.top.max(b.top),
        right: a.right.min(b.right),
        bottom: a.bottom.min(b.bottom),
    };
    (rect.left < rect.right && rect.top < rect.bottom).then_some(rect)
}

#[allow(non_upper_case_globals)]
unsafe fn read_view(
    uia: &IUIAutomation,
    window: HWND,
    bounds: RECT,
    visibility: Visibility,
) -> Result<Vec<Target>> {
    let root = uia.ElementFromHandle(window)?;
    let cache = uia.CreateCacheRequest()?;
    let action_properties = [
        (UIA_IsInvokePatternAvailablePropertyId, Action::Invoke),
        (
            UIA_IsExpandCollapsePatternAvailablePropertyId,
            Action::Expand,
        ),
        (
            UIA_IsSelectionItemPatternAvailablePropertyId,
            Action::Select,
        ),
        (UIA_IsTogglePatternAvailablePropertyId, Action::Toggle),
    ];
    for property in [
        UIA_BoundingRectanglePropertyId,
        UIA_ControlTypePropertyId,
        UIA_NamePropertyId,
        UIA_IsKeyboardFocusablePropertyId,
        UIA_AutomationIdPropertyId,
        UIA_AriaPropertiesPropertyId,
    ]
    .into_iter()
    .chain(action_properties.map(|(property, _)| property))
    {
        cache.AddProperty(property)?;
    }
    let candidates = uia.ControlViewCondition()?;
    let filter = uia.CreateAndConditionFromNativeArray(&[
        Some(candidates),
        Some(uia.CreatePropertyCondition(UIA_IsEnabledPropertyId, &VARIANT::from(true))?),
        Some(uia.CreatePropertyCondition(UIA_IsOffscreenPropertyId, &VARIANT::from(false))?),
    ])?;
    let collection = root.FindAllBuildCache(TreeScope_Descendants, &filter, &cache)?;
    let dpi = GetDpiForWindow(window).max(96) as i32;
    let scale = |pixels| (pixels * dpi + 48) / 96;
    let mut documents = Vec::new();
    let mut menu_areas = Vec::new();
    let mut toolbar_areas = Vec::new();
    let mut title_areas = Vec::new();
    let mut targets = Vec::new();
    for index in 0..collection.Length()?.min(6000) {
        let Some(target) = collection.GetElement(index).ok().and_then(|element| {
            let clipped = intersect(element.CachedBoundingRectangle().ok()?, bounds)?;
            if clipped.right - clipped.left < 5 || clipped.bottom - clipped.top < 5 {
                return None;
            }
            let role = element.CachedControlType().ok()?;
            match role {
                UIA_DocumentControlTypeId => documents.push(clipped),
                UIA_MenuBarControlTypeId => menu_areas.push(clipped),
                UIA_TitleBarControlTypeId => title_areas.push(clipped),
                UIA_ToolBarControlTypeId | UIA_TabControlTypeId
                    if clipped.top < bounds.top + scale(192)
                        && clipped.bottom - clipped.top <= scale(172) =>
                {
                    toolbar_areas.push(clipped);
                }
                _ => {}
            }
            let focusable = element
                .CachedIsKeyboardFocusable()
                .is_ok_and(|v| v.as_bool());
            let available = |action| {
                action_properties
                    .iter()
                    .find(|(_, candidate)| *candidate == action)
                    .and_then(|(property, _)| element.GetCachedPropertyValue(*property).ok())
                    .and_then(|value| bool::try_from(&value).ok())
                    .unwrap_or(false)
            };
            let action = if role == UIA_EditControlTypeId && focusable {
                Action::Focus
            } else if matches!(
                role,
                UIA_MenuItemControlTypeId | UIA_ComboBoxControlTypeId | UIA_TreeItemControlTypeId
            ) && available(Action::Expand)
            {
                Action::Expand
            } else if available(Action::Toggle) {
                Action::Toggle
            } else if matches!(
                role,
                UIA_TabItemControlTypeId | UIA_RadioButtonControlTypeId
            ) && available(Action::Select)
            {
                Action::Select
            } else if available(Action::Invoke) {
                Action::Invoke
            } else if available(Action::Expand) {
                Action::Expand
            } else if available(Action::Select) {
                Action::Select
            } else if focusable
                && matches!(
                    role,
                    UIA_EditControlTypeId
                        | UIA_ButtonControlTypeId
                        | UIA_HyperlinkControlTypeId
                        | UIA_ListItemControlTypeId
                        | UIA_TabItemControlTypeId
                        | UIA_MenuItemControlTypeId
                        | UIA_TreeItemControlTypeId
                        | UIA_ComboBoxControlTypeId
                )
            {
                Action::Focus
            } else {
                return None;
            };
            let name = element
                .CachedName()
                .map(|value| value.to_string())
                .unwrap_or_default();
            let window_command = matches!(
                role,
                UIA_ButtonControlTypeId | UIA_MenuItemControlTypeId | UIA_MenuBarControlTypeId
            ) && (element.CachedAutomationId().is_ok_and(|id| {
                matches!(
                    id.to_string().to_ascii_lowercase().as_str(),
                    "close"
                        | "minimize"
                        | "maximize"
                        | "restore"
                        | "closebutton"
                        | "minimizebutton"
                        | "maximizebutton"
                        | "restorebutton"
                        | "systemmenubar"
                        | "systemmenu"
                        | "captionbutton"
                )
            }) || matches!(
                name.to_lowercase().as_str(),
                "minimize"
                    | "minimise"
                    | "maximize"
                    | "maximise"
                    | "restore down"
                    | "close"
                    | "close window"
                    | "minimizar"
                    | "maximizar"
                    | "restaurar"
                    | "cerrar"
                    | "réduire"
                    | "agrandir"
                    | "fermer"
                    | "minimieren"
                    | "maximieren"
                    | "schließen"
            ));
            let refresh_after = matches!(action, Action::Invoke)
                && matches!(
                    role,
                    UIA_ButtonControlTypeId
                        | UIA_SplitButtonControlTypeId
                        | UIA_HyperlinkControlTypeId
                        | UIA_MenuItemControlTypeId
                        | UIA_ComboBoxControlTypeId
                )
                && element
                    .CachedAriaProperties()
                    .is_ok_and(|properties| menu_trigger(&properties.to_string()));
            Some(Target {
                element,
                action,
                bounds: clipped,
                name,
                role,
                window_command,
                refresh_after,
            })
        }) else {
            continue;
        };
        targets.push(target);
    }
    let caption = caption_buttons(window);
    targets.retain(|target| {
        let r = target.bounds;
        let center = ((r.left + r.right) / 2, (r.top + r.bottom) / 2);
        let covers_center = |area: RECT| {
            (area.left..area.right).contains(&center.0)
                && (area.top..area.bottom).contains(&center.1)
        };
        let inside_document = documents.iter().copied().any(covers_center);
        let top_corner = r.top < bounds.top + scale(38)
            && r.right > bounds.right - scale(176)
            && r.bottom - r.top <= scale(56)
            && r.right - r.left <= scale(85);
        let caption_control = !inside_document
            && (caption.is_some_and(covers_center)
                || (target.window_command
                    && (top_corner || title_areas.iter().copied().any(covers_center)))
                || (top_corner
                    && target.role == UIA_ButtonControlTypeId
                    && native_caption_hit(window, center)));
        if caption_control {
            return visibility.window_buttons;
        }
        if !visibility.menus && !inside_document {
            if menu_areas.iter().copied().any(covers_center) {
                return false;
            }
            if target.role != UIA_EditControlTypeId
                && (toolbar_areas.iter().copied().any(covers_center)
                    || (target.role == UIA_TabItemControlTypeId && r.top < bounds.top + scale(54))
                    || (target.role == UIA_HeaderItemControlTypeId
                        && r.top < bounds.top + scale(224)))
            {
                return false;
            }
        }
        true
    });
    let mut unique = HashSet::new();
    targets.retain(|target| {
        let r = target.bounds;
        unique.insert((r.left, r.top, r.right, r.bottom))
    });
    targets.sort_by_key(|target| {
        (
            target.bounds.top.div_euclid(12),
            target.bounds.left,
            target.bounds.top,
        )
    });
    targets.truncate(MAX_TARGETS);
    Ok(targets)
}

unsafe fn native_caption_hit(window: HWND, (x, y): (i32, i32)) -> bool {
    let packed = LPARAM((u32::from(x as u16) | (u32::from(y as u16) << 16)) as isize);
    let mut hit = 0usize;
    SendMessageTimeoutW(
        window,
        WM_NCHITTEST,
        WPARAM(0),
        packed,
        SMTO_ABORTIFHUNG,
        60,
        Some(&mut hit),
    )
    .0 != 0
        && matches!(hit as u32, HTCLOSE | HTMINBUTTON | HTMAXBUTTON | HTSYSMENU)
}

unsafe fn caption_buttons(window: HWND) -> Option<RECT> {
    let mut area = RECT::default();
    DwmGetWindowAttribute(
        window,
        DWMWA_CAPTION_BUTTON_BOUNDS,
        (&mut area as *mut RECT).cast(),
        size_of::<RECT>() as u32,
    )
    .ok()?;
    if area.left >= area.right || area.top >= area.bottom {
        return None;
    }
    let mut frame = RECT::default();
    GetWindowRect(window, &mut frame).ok()?;
    Some(RECT {
        left: area.left + frame.left,
        top: area.top + frame.top,
        right: area.right + frame.left,
        bottom: area.bottom + frame.top,
    })
}

#[allow(non_upper_case_globals)]
unsafe fn act(
    target: &Target,
    window: HWND,
    active: &AtomicU64,
    id: u64,
    double_click: bool,
) -> Result<bool> {
    let element = &target.element;
    let unavailable = || windows::core::Error::from_hresult(E_FAIL);
    if active.load(Ordering::Acquire) != id
        || GetForegroundWindow() != window
        || !element.CurrentIsEnabled()?.as_bool()
        || element.CurrentIsOffscreen()?.as_bool()
    {
        return Err(unavailable());
    }
    let visible =
        intersect(element.CurrentBoundingRectangle()?, target.bounds).ok_or_else(unavailable)?;
    if element.CurrentName()?.to_string() != target.name
        || active.load(Ordering::Acquire) != id
        || GetForegroundWindow() != window
    {
        return Err(unavailable());
    }
    if double_click {
        // The overlay is hidden before this request is sent.
        let _ = DwmFlush();
        let mut point = POINT::default();
        if !element
            .GetClickablePoint(&mut point)
            .is_ok_and(|found| found.as_bool() && crate::point_in(visible, point))
        {
            point = POINT {
                x: visible.left + (visible.right - visible.left) / 2,
                y: visible.top + (visible.bottom - visible.top) / 2,
            };
        }
        if active.load(Ordering::Acquire) == id
            && crate::click_point(window, point, crate::MouseClick::Double)
        {
            return Ok(false);
        }
        return Err(unavailable());
    }
    match target.action {
        Action::Focus => element.SetFocus()?,
        Action::Invoke => element
            .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)?
            .Invoke()?,
        Action::Toggle => element
            .GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)?
            .Toggle()?,
        Action::Select => element
            .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)?
            .Select()?,
        Action::Expand => {
            let control = element.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(
                UIA_ExpandCollapsePatternId,
            )?;
            match control.CurrentExpandCollapseState()? {
                ExpandCollapseState_Expanded | ExpandCollapseState_PartiallyExpanded => {
                    control.Collapse()?;
                }
                ExpandCollapseState_LeafNode => {
                    if let Ok(select) = element
                        .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(
                            UIA_SelectionItemPatternId,
                        )
                    {
                        select.Select()?;
                    } else if let Ok(invoke) = element
                        .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                    {
                        invoke.Invoke()?;
                    } else {
                        element.SetFocus()?;
                    }
                    return Ok(false);
                }
                _ => {
                    control.Expand()?;
                }
            }
            return Ok(true);
        }
    }
    Ok(target.refresh_after)
}

fn menu_trigger(properties: &str) -> bool {
    properties.split(';').any(|property| {
        let Some((name, value)) = property.split_once('=') else {
            return false;
        };
        let name = name.trim();
        let value = value.trim();
        (name.eq_ignore_ascii_case("expanded")
            && (value.eq_ignore_ascii_case("true") || value.eq_ignore_ascii_case("false")))
            || (name.eq_ignore_ascii_case("haspopup")
                && ["true", "menu", "listbox", "tree", "grid", "dialog"]
                    .iter()
                    .any(|popup| value.eq_ignore_ascii_case(popup)))
    })
}

#[cfg(test)]
mod tests {
    use super::menu_trigger;

    #[test]
    fn rescan_only_when_the_activated_control_exposes_a_disclosure_or_popup() {
        assert!(menu_trigger("haspopup=menu;expanded=false"));
        assert!(menu_trigger("expanded=true;level=1"));
        assert!(menu_trigger("HasPopup = dialog"));
        assert!(!menu_trigger("haspopup=false;expanded=undefined"));
        assert!(!menu_trigger("label=Open menu;selected=false"));
    }
}
