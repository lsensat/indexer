use crate::ui::window_dpi;
use crate::{
    OPEN_APPS, SAVE_SHORTCUTS,
    config::{AppShortcut, Config, InstalledApp, valid_web_address},
    overlay::{set_text, wide},
};
use std::mem::size_of;
use windows::{
    Win32::{
        Foundation::*,
        UI::{
            Controls::{DRAWITEMSTRUCT, Dialogs::*},
            HiDpi::AdjustWindowRectExForDpi,
            Input::KeyboardAndMouse::SetFocus,
            WindowsAndMessaging::*,
        },
    },
    core::{PCWSTR, PWSTR, Result, w},
};

use crate::ui::{
    ButtonStyle, CLOSE, EDIT_FRAME_FIRST, HELP, Layout, SHORTCUT_FONTS, STATUS, TextStyle,
    WindowLayout, draw_button, draw_edit_frame, post_owner, read_text, register_window,
    set_caption_theme, window_message,
};
const CLASS: PCWSTR = w!("Keyhint.Shortcuts.081e7718");
pub(crate) unsafe fn register(instance: HINSTANCE, icon: HICON) -> Result<()> {
    register_window(instance, icon, CLASS, Some(procedure))
}
const SAVE_SLOTS: usize = 5;
const SLOT_FIELD: usize = 100;
const SLOT_BROWSE: usize = 200;
const SLOT_APPS: usize = 300;
unsafe fn browse(owner: HWND) -> Option<String> {
    let mut file = vec![0u16; 32768];
    let filter = wide("Apps and Windows shortcuts\0*.exe;*.lnk\0");
    let initial = std::env::var("ProgramData").ok().map(|folder| {
        wide(&format!(
            "{folder}\\Microsoft\\Windows\\Start Menu\\Programs"
        ))
    });
    let mut dialog = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrFile: PWSTR(file.as_mut_ptr()),
        nMaxFile: file.len() as u32,
        lpstrInitialDir: initial
            .as_ref()
            .map_or(PCWSTR::null(), |path| PCWSTR(path.as_ptr())),
        Flags: OFN_EXPLORER
            | OFN_FILEMUSTEXIST
            | OFN_PATHMUSTEXIST
            | OFN_NOCHANGEDIR
            | OFN_NODEREFERENCELINKS,
        ..Default::default()
    };
    GetOpenFileNameW(&mut dialog).as_bool().then(|| {
        String::from_utf16_lossy(&file[..file.iter().position(|&c| c == 0).unwrap_or(file.len())])
    })
}

pub struct ShortcutsPanel {
    pub window: HWND,
    fields: Vec<HWND>,
    installed: [Option<InstalledApp>; 10],
    status: HWND,
}

impl ShortcutsPanel {
    pub unsafe fn open(
        instance: HINSTANCE,
        owner: HWND,
        parent: HWND,
        config: &Config,
    ) -> Result<Self> {
        let mut parent_area = RECT::default();
        GetWindowRect(parent, &mut parent_area)?;
        let style = WS_CAPTION | WS_SYSMENU | WS_POPUP;
        let ex = WS_EX_CONTROLPARENT | WS_EX_APPWINDOW;
        let window = CreateWindowExW(
            ex,
            CLASS,
            w!("Indexer App Shortcuts"),
            style,
            parent_area.left,
            parent_area.top,
            640,
            500,
            Some(owner),
            None,
            Some(instance),
            None,
        )?;
        set_caption_theme(window);
        let dpi = window_dpi(window);
        let scale = |n| (n * dpi as i32 + 48) / 96;
        let result = (|| {
            let mut frame = RECT {
                left: 0,
                top: 0,
                right: scale(640),
                bottom: scale(467),
            };
            AdjustWindowRectExForDpi(&mut frame, style, false, ex, dpi)?;
            SetWindowPos(
                window,
                None,
                parent_area.left,
                parent_area.top,
                frame.right - frame.left,
                frame.bottom - frame.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            )?;
            let window_layout = WindowLayout::install(window, dpi, SHORTCUT_FONTS, None)?;
            let layout = Layout {
                window,
                instance,
                dpi,
                layout: &window_layout,
                page: None,
            };
            layout.label(HELP, "PREFERENCES   /   KEYHINT", [28, 15, 584, 18], 3)?;
            layout.label(0, "Number shortcuts", [28, 35, 584, 34], 1)?;
            layout.label(
                HELP,
                "Paste an http:// or https:// address, pick an app, or browse to a shortcut.",
                [28, 73, 584, 24],
                0,
            )?;
            let mut fields = Vec::new();
            for (row, digit) in (1..=9).chain([0]).enumerate() {
                let y = 109 + row as i32 * 29;
                layout.label(0, &digit.to_string(), [30, y + 1, 24, 24], 2)?;
                fields.push(layout.edit(
                    SLOT_FIELD + digit,
                    config.app_shortcuts[digit].label(),
                    [60, y, 369, 24],
                    32767,
                )?);
                layout.button(SLOT_APPS + digit, "Apps…", [439, y, 79, 24])?;
                layout.button(SLOT_BROWSE + digit, "Browse…", [528, y, 84, 24])?;
            }
            let status = layout.label(
                STATUS,
                "Press its number in hint mode. Clear a field to remove its shortcut.",
                [28, 401, 584, 19],
                3,
            )?;
            layout.button(CLOSE, "Close", [412, 426, 90, 30])?;
            layout.button(SAVE_SLOTS, "Save", [522, 426, 90, 30])?;
            Ok(Self {
                window,
                fields,
                installed: std::array::from_fn(|digit| match &config.app_shortcuts[digit] {
                    AppShortcut::Installed(app) => Some(app.clone()),
                    AppShortcut::Path(_) | AppShortcut::Website { .. } => None,
                }),
                status,
            })
        })();
        if let Ok(panel) = &result {
            let _ = ShowWindow(window, SW_SHOW);
            let _ = SetForegroundWindow(window);
            let _ = SetFocus(Some(panel.fields[0]));
        } else {
            let _ = DestroyWindow(window);
        }
        result
    }

    pub unsafe fn read(&self) -> std::result::Result<[AppShortcut; 10], String> {
        let mut slots: [AppShortcut; 10] = Default::default();
        for (field, digit) in self.fields.iter().zip((1..=9).chain([0])) {
            let input = read_text(*field);
            if let Some(app) = self.installed[digit]
                .as_ref()
                .filter(|app| app.name == input)
            {
                slots[digit] = AppShortcut::Installed(app.clone());
                continue;
            }
            let value = input.trim().trim_matches('"').to_owned();
            if valid_web_address(&value) {
                slots[digit] = AppShortcut::Website { url: value };
                continue;
            }
            if !value.is_empty()
                && (crate::apps::shortcut_kind(&value).is_none()
                    || !std::path::Path::new(&value).is_file())
            {
                return Err(format!(
                    "Shortcut {digit} needs a web address or an existing .exe or .lnk file."
                ));
            }
            slots[digit] = AppShortcut::Path(value);
        }
        Ok(slots)
    }

    pub unsafe fn assign(&mut self, digit: usize, app: InstalledApp) {
        if let Some(field) = self.fields.get((digit + 9) % 10) {
            set_text(*field, &app.name);
            self.installed[digit] = Some(app);
            self.status("App selected. Save to apply this shortcut.");
        }
    }

    pub unsafe fn status(&self, text: &str) {
        set_text(self.status, text);
    }
}

impl Drop for ShortcutsPanel {
    fn drop(&mut self) {
        unsafe {
            if IsWindow(Some(self.window)).as_bool() {
                let _ = DestroyWindow(self.window);
            }
        }
    }
}

unsafe extern "system" fn procedure(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND => {
            let id = w.0 & 0xffff;
            match id {
                SAVE_SLOTS => post_owner(hwnd, SAVE_SHORTCUTS, 0),
                CLOSE => {
                    let _ = DestroyWindow(hwnd);
                }
                id if id >= EDIT_FRAME_FIRST => {
                    if let Ok(edit) = GetDlgItem(Some(hwnd), (id - EDIT_FRAME_FIRST) as i32) {
                        let _ = SetFocus(Some(edit));
                    }
                }
                id if (SLOT_BROWSE..SLOT_BROWSE + 10).contains(&id) => {
                    if let Some(path) = browse(hwnd) {
                        if let Ok(field) =
                            GetDlgItem(Some(hwnd), (SLOT_FIELD + id - SLOT_BROWSE) as i32)
                        {
                            set_text(field, &path);
                        }
                    }
                }
                id if (SLOT_APPS..SLOT_APPS + 10).contains(&id) => {
                    post_owner(hwnd, OPEN_APPS, (id - SLOT_APPS) as isize)
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_DRAWITEM if l.0 != 0 => {
            let item = &*(l.0 as *const DRAWITEMSTRUCT);
            let id = item.CtlID as usize;
            if id >= EDIT_FRAME_FIRST {
                draw_edit_frame(item);
            } else {
                draw_button(
                    hwnd,
                    item,
                    ButtonStyle {
                        primary: id == SAVE_SLOTS,
                        ..Default::default()
                    },
                );
            }
            LRESULT(1)
        }
        WM_CTLCOLORSTATIC => {
            let text = match GetDlgCtrlID(HWND(l.0 as *mut _)) as usize {
                STATUS => TextStyle::Status,
                HELP => TextStyle::Muted,
                _ => TextStyle::Normal,
            };
            window_message(hwnd, msg, w, l, text, false)
        }
        _ => window_message(hwnd, msg, w, l, TextStyle::Normal, false),
    }
}
