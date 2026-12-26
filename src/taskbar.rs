use std::{
    collections::HashSet,
    sync::mpsc::{self, Receiver, Sender},
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        System::{Com::*, Variant::VARIANT},
        UI::{
            Accessibility::*,
            WindowsAndMessaging::{FindWindowW, PostMessageW},
        },
    },
    core::{Result, w},
};

pub struct Slot {
    pub id: String,
    pub name: String,
}

pub struct Layout {
    pub request: u64,
    pub slots: Vec<Slot>,
}

pub struct Reader {
    pub requests: Sender<u64>,
    pub replies: Receiver<Layout>,
}

impl Reader {
    pub fn start(owner: HWND) -> Self {
        let (send, requests) = mpsc::channel::<u64>();
        let (reply, receive) = mpsc::channel();
        let owner = owner.0 as isize;
        std::thread::spawn(move || unsafe {
            let com = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
            let uia =
                CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_INPROC_SERVER);
            while let Ok(request) = requests.recv() {
                let request = requests.try_iter().last().unwrap_or(request);
                let slots = uia
                    .as_ref()
                    .ok()
                    .and_then(|uia| read(uia).ok())
                    .unwrap_or_default();
                if reply.send(Layout { request, slots }).is_err() {
                    break;
                }
                let _ = PostMessageW(
                    Some(HWND(owner as *mut _)),
                    crate::TASKBAR_READY,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
            drop(uia);
            if com {
                CoUninitialize();
            }
        });
        Self {
            requests: send,
            replies: receive,
        }
    }
}

unsafe fn read(automation: &IUIAutomation) -> Result<Vec<Slot>> {
    let taskbar = FindWindowW(w!("Shell_TrayWnd"), None)?;
    let element = automation.ElementFromHandle(taskbar)?;
    let cache = automation.CreateCacheRequest()?;
    for property in [
        UIA_BoundingRectanglePropertyId,
        UIA_ClassNamePropertyId,
        UIA_AutomationIdPropertyId,
        UIA_NamePropertyId,
        UIA_ControlTypePropertyId,
    ] {
        cache.AddProperty(property)?;
    }
    let visible =
        automation.CreatePropertyCondition(UIA_IsOffscreenPropertyId, &VARIANT::from(false))?;
    let items = element.FindAllBuildCache(TreeScope_Descendants, &visible, &cache)?;
    let mut positioned = Vec::new();
    let mut used = HashSet::new();
    for index in 0..items.Length()?.min(768) {
        let Ok(item) = items.GetElement(index) else {
            continue;
        };
        let class = item
            .CachedClassName()
            .map(|id| id.to_string().to_lowercase())
            .unwrap_or_default();
        let id = item
            .CachedAutomationId()
            .map(|id| id.to_string())
            .unwrap_or_default();
        let lower = id.to_lowercase();
        let named = class.contains("tasklistbutton")
            || class.contains("taskbutton")
            || lower.starts_with("appid:")
            || lower.starts_with("appusermodelid:");
        if !named
            && !item.CachedControlType().is_ok_and(|role| {
                role == UIA_ButtonControlTypeId || role == UIA_ListItemControlTypeId
            })
        {
            continue;
        }
        let name = item
            .CachedName()
            .map(|name| name.to_string())
            .unwrap_or_default();
        let (Ok(rect), true) = (
            item.CachedBoundingRectangle(),
            name.len() <= 512 && id.len() <= 512,
        ) else {
            continue;
        };
        if rect.right <= rect.left || rect.bottom <= rect.top || (name.is_empty() && id.is_empty())
        {
            continue;
        }
        let id = lower
            .strip_prefix("appid:")
            .or_else(|| lower.strip_prefix("appusermodelid:"))
            .unwrap_or(&lower)
            .trim()
            .to_owned();
        if used.insert((rect.left, rect.top, rect.right, rect.bottom)) {
            positioned.push((
                rect.left,
                rect.top,
                named,
                Slot {
                    id,
                    name: name.to_lowercase(),
                },
            ));
        }
    }
    positioned.sort_by_key(|(x, y, _, _)| (*x, *y));
    let has_app_buttons = positioned.iter().any(|(_, _, named, _)| *named);
    Ok(positioned
        .into_iter()
        .filter(|(_, _, named, _)| !has_app_buttons || *named)
        .take(128)
        .map(|(_, _, _, slot)| slot)
        .collect())
}
