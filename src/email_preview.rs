use crate::ui::window_dpi;
use crate::{
    PICKER_DEACTIVATED, PICKER_MOVED, apps,
    config::valid_web_address,
    outlook,
    overlay::{set_text, wide},
};
use std::{
    cell::{Cell, RefCell},
    mem::size_of,
    ops::Range,
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::{
            Dwm::{
                DWMWA_BORDER_COLOR, DWMWA_EXTENDED_FRAME_BOUNDS, DWMWA_WINDOW_CORNER_PREFERENCE,
                DWMWCP_ROUND, DwmGetWindowAttribute, DwmSetWindowAttribute,
            },
            Gdi::*,
        },
        System::LibraryLoader::{GetModuleHandleW, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
        UI::{
            Controls::RichEdit::{
                CFE_BOLD, CFE_EFFECTS, CFE_LINK, CFE_UNDERLINE, CFM_BOLD, CFM_COLOR, CFM_LINK,
                CFM_MASK, CFM_UNDERLINE, CHARFORMATW, CHARRANGE, EM_EXSETSEL, EM_GETTEXTRANGE,
                EM_SETBKGNDCOLOR, EM_SETCHARFORMAT, EM_SETEDITSTYLE, EM_SETEVENTMASK, EN_LINK,
                ENLINK, ENM_LINK, MSFTEDIT_CLASS, SCF_DEFAULT, SCF_SELECTION,
                SES_NOFOCUSLINKNOTIFY, TEXTRANGEW,
            },
            Controls::{
                EM_LINESCROLL, EM_SCROLL, EM_SCROLLCARET, EM_SETSEL, NMHDR, TOOLTIPS_CLASSW,
                TTF_ABSOLUTE, TTF_TRACK, TTM_ADDTOOLW, TTM_TRACKACTIVATE, TTM_TRACKPOSITION,
                TTM_UPDATETIPTEXTW, TTS_ALWAYSTIP, TTS_NOPREFIX, TTTOOLINFOW, WM_MOUSELEAVE,
            },
            Input::KeyboardAndMouse::{SetFocus, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent},
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::*,
        },
    },
    core::{PCWSTR, PWSTR, Result, w},
};

use crate::ui::{
    Layout, PREVIEW_FONTS, TextStyle, WindowLayout, high_contrast, palette, post_owner,
    register_window, scale, set_caption_theme, set_edit_margins, window_message,
};
const CLASS: PCWSTR = w!("Keyhint.EmailPreview.081e7718");
pub(crate) unsafe fn register(instance: HINSTANCE, icon: HICON) -> Result<()> {
    register_window(instance, icon, CLASS, Some(procedure))
}
const RICH_EDIT_DLL: PCWSTR = w!("Msftedit.dll");
const MAIL_PREVIEW: usize = 84;
thread_local! {
    static PREVIEW_LINK_PRESSED: Cell<Option<(HWND, i32, i32)>> = const { Cell::new(None) };
    static PREVIEW_CONTACT_LINKS: RefCell<Option<PreviewContactLinks>> = const { RefCell::new(None) };
    static PREVIEW_CONTACT_HOVERED: Cell<bool> = const { Cell::new(false) };

}
unsafe fn preview_format(
    edit: HWND,
    range: Option<Range<i32>>,
    mask: CFM_MASK,
    effects: CFE_EFFECTS,
    color: COLORREF,
) {
    let scope = if let Some(range) = range {
        let selection = CHARRANGE {
            cpMin: range.start,
            cpMax: range.end,
        };
        SendMessageW(
            edit,
            EM_EXSETSEL,
            None,
            Some(LPARAM((&selection as *const CHARRANGE) as isize)),
        );
        SCF_SELECTION
    } else {
        SCF_DEFAULT
    };
    let format = CHARFORMATW {
        cbSize: size_of::<CHARFORMATW>() as u32,
        dwMask: mask,
        dwEffects: effects,
        crTextColor: color,
        ..Default::default()
    };
    SendMessageW(
        edit,
        EM_SETCHARFORMAT,
        Some(WPARAM(scope as usize)),
        Some(LPARAM((&format as *const CHARFORMATW) as isize)),
    );
}

fn email_address(text: &str) -> bool {
    let Some((user, domain)) = text.split_once('@') else {
        return false;
    };
    !user.is_empty()
        && user
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._+-'".contains(&byte))
        && domain.contains('.')
        && domain.split('.').all(|label| {
            !label.is_empty()
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
}

fn preview_link_target(text: &str) -> Option<String> {
    if text.len() > 8192 {
        return None;
    }
    let address = text
        .split_once(':')
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("mailto"))
        .map_or(text, |(_, address)| address);
    if email_address(address) {
        return Some(format!("mailto:{address}"));
    }
    if text
        .get(..4)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("www."))
    {
        let url = format!("https://{text}");
        return valid_web_address(&url).then_some(url);
    }
    valid_web_address(text).then(|| text.to_owned())
}

unsafe fn open_preview_link(edit: HWND, range: CHARRANGE) {
    let address = PREVIEW_CONTACT_LINKS.with_borrow(|state| {
        state
            .as_ref()
            .filter(|state| state.edit == edit)
            .and_then(|state| {
                state
                    .contacts
                    .iter()
                    .find(|contact| contact.range.contains(&range.cpMin))
            })
            .map(|contact| contact.address.clone())
    });
    hide_contact_tooltip(edit);
    if let Some(address) = address {
        apps::shell_open(edit, &format!("mailto:{address}"));
        return;
    }
    let Some(length) = range
        .cpMax
        .checked_sub(range.cpMin)
        .filter(|length| (1..=8192).contains(length))
    else {
        return;
    };
    let mut buffer = vec![0u16; length as usize + 1];
    let text_range = TEXTRANGEW {
        chrg: range,
        lpstrText: PWSTR(buffer.as_mut_ptr()),
    };
    let length = SendMessageW(
        edit,
        EM_GETTEXTRANGE,
        None,
        Some(LPARAM((&text_range as *const TEXTRANGEW) as isize)),
    )
    .0
    .max(0) as usize;
    let text = String::from_utf16_lossy(&buffer[..length.min(buffer.len())]);
    if let Some(target) = preview_link_target(&text) {
        apps::shell_open(edit, &target);
    }
}

struct PreviewContactLink {
    range: Range<i32>,
    address: String,
}

struct PreviewContactLinks {
    edit: HWND,
    tooltip: HWND,
    contacts: Vec<PreviewContactLink>,
    hovered: Option<usize>,
    tooltip_text: Vec<u16>,
}

struct RenderedPreview {
    text: String,
    labels: Vec<Range<i32>>,
    contacts: Vec<PreviewContactLink>,
}

fn append_preview_contact(
    text: &mut String,
    contacts: &mut Vec<PreviewContactLink>,
    contact: &outlook::PreviewContact,
) {
    let name = contact.name.trim();
    let (display, inline_address) = name
        .strip_suffix('>')
        .and_then(|name| name.rsplit_once('<'))
        .filter(|(_, address)| email_address(address.trim()))
        .map_or((name, None), |(name, address)| {
            (name.trim(), Some(address.trim()))
        });
    let address = contact
        .address
        .as_deref()
        .map(str::trim)
        .filter(|address| email_address(address))
        .or(inline_address)
        .or_else(|| email_address(display).then_some(display));
    let visible = if display.is_empty() {
        address.unwrap_or("(Unknown)")
    } else {
        display
    };
    let start = text.encode_utf16().count() as i32;
    text.push_str(&visible.replace(['\r', '\n', '\0'], " "));
    if let Some(address) = address {
        contacts.push(PreviewContactLink {
            range: start..text.encode_utf16().count() as i32,
            address: address.to_owned(),
        });
    }
}

fn render_mail_preview(preview: &outlook::Preview) -> RenderedPreview {
    let mut rendered = RenderedPreview {
        text: String::new(),
        labels: Vec::new(),
        contacts: Vec::new(),
    };
    let mut heading = |label: &str, text: &mut String| {
        let start = text.encode_utf16().count() as i32;
        rendered.labels.push(start..start + label.len() as i32);
        text.push_str(label);
        text.push(' ');
    };
    heading("From:", &mut rendered.text);
    append_preview_contact(&mut rendered.text, &mut rendered.contacts, &preview.sender);
    rendered.text.push('\r');
    for (label, contacts) in [("To:", &preview.recipients), ("Cc:", &preview.cc)] {
        if label == "Cc:" && contacts.is_empty() {
            continue;
        }
        heading(label, &mut rendered.text);
        for (index, contact) in contacts.iter().enumerate() {
            if index != 0 {
                rendered.text.push_str("; ");
            }
            append_preview_contact(&mut rendered.text, &mut rendered.contacts, contact);
        }
        rendered.text.push('\r');
    }
    heading("Subject:", &mut rendered.text);
    rendered
        .text
        .push_str(&preview.subject.replace(['\r', '\n', '\0'], " "));
    rendered.text.push_str("\r\r");
    rendered.text.push_str(
        &preview
            .body
            .replace("\r\n", "\r")
            .replace('\n', "\r")
            .replace('\0', "�"),
    );
    rendered
}

fn contact_tool(edit: HWND) -> TTTOOLINFOW {
    TTTOOLINFOW {
        cbSize: size_of::<TTTOOLINFOW>() as u32,
        uFlags: TTF_TRACK | TTF_ABSOLUTE,
        hwnd: edit,
        uId: 1,
        ..Default::default()
    }
}

unsafe fn create_contact_tooltip(owner: HWND, edit: HWND, instance: HINSTANCE) -> Result<HWND> {
    let tooltip = CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
        TOOLTIPS_CLASSW,
        w!(""),
        WS_POPUP | WINDOW_STYLE(TTS_ALWAYSTIP | TTS_NOPREFIX),
        0,
        0,
        0,
        0,
        Some(owner),
        None,
        Some(instance),
        None,
    )?;
    let mut tool = contact_tool(edit);
    tool.lpszText = PWSTR(w!("").as_ptr().cast_mut());
    if SendMessageW(
        tooltip,
        TTM_ADDTOOLW,
        None,
        Some(LPARAM((&tool as *const TTTOOLINFOW) as isize)),
    )
    .0 == 0
    {
        let _ = DestroyWindow(tooltip);
        return Err(windows::core::Error::from_hresult(E_FAIL));
    }
    Ok(tooltip)
}

unsafe fn hide_contact_tooltip(edit: HWND) {
    PREVIEW_CONTACT_LINKS.with(|state| {
        if let Ok(mut state) = state.try_borrow_mut()
            && let Some(state) = state.as_mut().filter(|state| state.edit == edit)
            && state.hovered.take().is_some()
        {
            let tool = contact_tool(edit);
            SendMessageW(
                state.tooltip,
                TTM_TRACKACTIVATE,
                None,
                Some(LPARAM((&tool as *const TTTOOLINFOW) as isize)),
            );
        }
    });
}

unsafe fn clear_preview_contacts(edit: HWND) {
    hide_contact_tooltip(edit);
    PREVIEW_CONTACT_LINKS.with_borrow_mut(|state| {
        if state.as_ref().is_some_and(|state| state.edit == edit) {
            *state = None;
        }
    });
    PREVIEW_LINK_PRESSED.set(None);
}

unsafe fn hover_preview_contact(edit: HWND, range: CHARRANGE) {
    PREVIEW_CONTACT_LINKS.with(|state| {
        let Ok(mut state) = state.try_borrow_mut() else {
            return;
        };
        let Some(state) = state
            .as_mut()
            .filter(|state| state.edit == edit && !state.tooltip.is_invalid())
        else {
            return;
        };
        let Some(index) = state
            .contacts
            .iter()
            .position(|contact| contact.range.contains(&range.cpMin))
        else {
            return;
        };
        PREVIEW_CONTACT_HOVERED.set(true);
        if state.hovered == Some(index) {
            return;
        }
        let mut cursor = POINT::default();
        if GetCursorPos(&mut cursor).is_err() {
            return;
        }
        let mut tool = contact_tool(edit);
        let mut text = wide(&state.contacts[index].address);
        tool.lpszText = PWSTR(text.as_mut_ptr());
        SendMessageW(
            state.tooltip,
            TTM_UPDATETIPTEXTW,
            None,
            Some(LPARAM((&tool as *const TTTOOLINFOW) as isize)),
        );
        state.tooltip_text = text;
        let offset = (window_dpi(edit) as i32 * 16) / 96;
        let position = (cursor.x as u16 as u32) | (((cursor.y + offset) as u16 as u32) << 16);
        SendMessageW(
            state.tooltip,
            TTM_TRACKPOSITION,
            None,
            Some(LPARAM(position as isize)),
        );
        SendMessageW(
            state.tooltip,
            TTM_TRACKACTIVATE,
            Some(WPARAM(1)),
            Some(LPARAM((&tool as *const TTTOOLINFOW) as isize)),
        );
        state.hovered = Some(index);
        let mut tracking = TRACKMOUSEEVENT {
            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: TME_LEAVE,
            hwndTrack: edit,
            dwHoverTime: 0,
        };
        let _ = TrackMouseEvent(&mut tracking);
    });
}

unsafe extern "system" fn preview_link_behavior(
    edit: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    id: usize,
    _data: usize,
) -> LRESULT {
    if msg == WM_MOUSEMOVE {
        PREVIEW_CONTACT_HOVERED.set(false);
    }
    if matches!(msg, WM_MOUSELEAVE | WM_NCDESTROY) {
        hide_contact_tooltip(edit);
    }
    if msg == WM_NCDESTROY {
        let _ = RemoveWindowSubclass(edit, Some(preview_link_behavior), id);
    }
    let result = DefSubclassProc(edit, msg, w, l);
    if msg == WM_MOUSEMOVE && !PREVIEW_CONTACT_HOVERED.get() {
        hide_contact_tooltip(edit);
    }
    result
}

pub(crate) struct EmailPreview {
    pub window: HWND,
    preview: HWND,
    contact_tooltip: HWND,
    rich_preview: bool,
    wheel_remainder: Cell<i32>,
}

impl EmailPreview {
    pub unsafe fn open(window: HWND, instance: HINSTANCE) -> Result<Self> {
        let mut anchor = RECT::default();
        GetWindowRect(window, &mut anchor)?;
        let preview_window = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            CLASS,
            w!("Email preview"),
            WS_POPUP | WS_BORDER,
            anchor.left,
            anchor.top,
            0,
            0,
            Some(window),
            None,
            Some(instance),
            None,
        )?;
        set_caption_theme(preview_window);
        let corner = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            preview_window,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&raw const corner).cast(),
            size_of_val(&corner) as u32,
        );
        if !high_contrast() {
            let border = palette().border;
            let _ = DwmSetWindowAttribute(
                preview_window,
                DWMWA_BORDER_COLOR,
                (&border as *const COLORREF).cast(),
                size_of_val(&border) as u32,
            );
        }
        let result = (|| {
            let dpi = window_dpi(preview_window);
            let window_layout =
                WindowLayout::install(preview_window, dpi, PREVIEW_FONTS, Some(reflow_preview))?;
            let preview_layout = Layout {
                window: preview_window,
                instance,
                dpi,
                layout: &window_layout,
                page: None,
            };
            let rich_preview = GetModuleHandleW(RICH_EDIT_DLL).is_ok()
                || LoadLibraryExW(RICH_EDIT_DLL, None, LOAD_LIBRARY_SEARCH_SYSTEM32).is_ok();
            let preview = preview_layout.child(
                if rich_preview {
                    MSFTEDIT_CLASS
                } else {
                    w!("EDIT")
                },
                MAIL_PREVIEW,
                "",
                [0, 0, 1, 1],
                WS_EX_LEFT,
                WS_VSCROLL | WINDOW_STYLE((ES_MULTILINE | ES_AUTOVSCROLL | ES_READONLY) as u32),
                0,
            )?;
            if rich_preview {
                SendMessageW(
                    preview,
                    EM_SETEDITSTYLE,
                    Some(WPARAM(SES_NOFOCUSLINKNOTIFY as usize)),
                    Some(LPARAM(SES_NOFOCUSLINKNOTIFY as isize)),
                );
                SendMessageW(
                    preview,
                    EM_SETEVENTMASK,
                    None,
                    Some(LPARAM(ENM_LINK as isize)),
                );
                let _ = SetWindowSubclass(preview, Some(preview_link_behavior), 1, 0);
            }
            let contact_tooltip = if rich_preview {
                create_contact_tooltip(preview_window, preview, instance).unwrap_or_default()
            } else {
                HWND::default()
            };
            set_edit_margins(preview, dpi, 9);
            Ok(Self {
                window: preview_window,
                preview,
                contact_tooltip,
                rich_preview,
                wheel_remainder: Cell::new(0),
            })
        })();
        if result.is_err() {
            let _ = DestroyWindow(preview_window);
        }
        result
    }
    pub unsafe fn show(&self, visible: bool, query: HWND) {
        if visible {
            if self.place(true).is_ok() {
                let _ = ShowWindow(self.window, SW_SHOWNOACTIVATE);
                if let Ok(picker) = GetWindow(self.window, GW_OWNER) {
                    post_owner(picker, PICKER_MOVED, 0);
                }
            }
        } else {
            let restore_focus = GetForegroundWindow() == self.window;
            clear_preview_contacts(self.preview);
            let _ = ShowWindow(self.window, SW_HIDE);
            set_text(self.preview, "");
            if restore_focus {
                if let Ok(owner) = GetWindow(self.window, GW_OWNER) {
                    let _ = SetForegroundWindow(owner);
                }
                let _ = SetFocus(Some(query));
            }
        }
    }

    pub unsafe fn position_preview(&self) -> Result<()> {
        self.place(false)
    }

    unsafe fn place(&self, allow_picker_move: bool) -> Result<()> {
        let owner = GetWindow(self.window, GW_OWNER)?;
        let picker = WindowFrame::read(owner)?;
        let mut monitor = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        GetMonitorInfoW(
            MonitorFromWindow(owner, MONITOR_DEFAULTTONEAREST),
            &mut monitor,
        )
        .ok()?;
        let placement = preview_placement(
            picker.visible,
            monitor.rcWork,
            window_dpi(owner),
            allow_picker_move,
        );
        if let Some(position) = placement.picker {
            SetWindowPos(
                owner,
                None,
                position.x + picker.outer.left - picker.visible.left,
                position.y + picker.outer.top - picker.visible.top,
                0,
                0,
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOSIZE,
            )?;
        }
        let area = WindowFrame::read(self.window)?.outer_for(placement.preview);
        SetWindowPos(
            self.window,
            Some(HWND_TOP),
            area.left,
            area.top,
            area.right - area.left,
            area.bottom - area.top,
            SWP_NOACTIVATE | SWP_NOOWNERZORDER,
        )?;
        fit_preview(self.window, window_dpi(self.window))
    }

    pub unsafe fn set_preview_text(&self, text: &str) {
        clear_preview_contacts(self.preview);
        self.wheel_remainder.set(0);
        if self.rich_preview {
            let colors = palette();
            SendMessageW(
                self.preview,
                EM_SETBKGNDCOLOR,
                None,
                Some(LPARAM(colors.field.0 as isize)),
            );
            preview_format(
                self.preview,
                None,
                CFM_COLOR | CFM_BOLD | CFM_LINK | CFM_UNDERLINE,
                CFE_EFFECTS(0),
                colors.text,
            );
        }
        set_text(self.preview, text);
        self.reset_preview_scroll();
    }

    pub unsafe fn set_mail_preview(&self, preview: &outlook::Preview) {
        let RenderedPreview {
            text,
            labels,
            contacts,
        } = render_mail_preview(preview);
        self.set_preview_text(&text);
        if !self.rich_preview {
            return;
        }
        let colors = palette();
        for label in labels {
            preview_format(self.preview, Some(label), CFM_BOLD, CFE_BOLD, colors.text);
        }
        for contact in &contacts {
            preview_format(
                self.preview,
                Some(contact.range.clone()),
                CFM_LINK | CFM_UNDERLINE | CFM_COLOR,
                CFE_LINK | CFE_UNDERLINE,
                colors.status,
            );
        }
        let mut offset = 0;
        for token in
            text.split_inclusive(|ch: char| ch.is_whitespace() || matches!(ch, '<' | '>' | '"'))
        {
            let leading = token.trim_start_matches(['(', '[', '{']);
            let candidate = leading.trim_end_matches(|ch: char| {
                ch.is_whitespace()
                    || matches!(ch, '<' | '>' | '"' | ')' | ']' | '}' | ',' | ';' | '.')
            });
            let start = offset + (token.len() - leading.len()) as i32;
            if preview_link_target(candidate).is_some() {
                let end = start + candidate.encode_utf16().count() as i32;
                preview_format(
                    self.preview,
                    Some(start..end),
                    CFM_LINK | CFM_UNDERLINE | CFM_COLOR,
                    CFE_LINK | CFE_UNDERLINE,
                    colors.status,
                );
            }
            offset += token.encode_utf16().count() as i32;
        }
        PREVIEW_CONTACT_LINKS.with_borrow_mut(|state| {
            *state = Some(PreviewContactLinks {
                edit: self.preview,
                tooltip: self.contact_tooltip,
                contacts,
                hovered: None,
                tooltip_text: Vec::new(),
            });
        });
        self.reset_preview_scroll();
    }

    unsafe fn reset_preview_scroll(&self) {
        SendMessageW(self.preview, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(0)));
        SendMessageW(self.preview, EM_SCROLLCARET, None, None);
    }

    pub unsafe fn scroll_preview(&self, down: bool) {
        hide_contact_tooltip(self.preview);
        let direction = if down { SB_PAGEDOWN } else { SB_PAGEUP };
        SendMessageW(
            self.preview,
            EM_SCROLL,
            Some(WPARAM(direction.0 as usize)),
            None,
        );
    }

    pub unsafe fn scroll_preview_wheel(&self, delta: i32) {
        hide_contact_tooltip(self.preview);
        let total = self.wheel_remainder.get() + delta;
        let steps = total / WHEEL_DELTA as i32;
        self.wheel_remainder.set(total % WHEEL_DELTA as i32);
        if steps == 0 {
            return;
        }
        let mut lines = 3u32;
        let _ = SystemParametersInfoW(
            SPI_GETWHEELSCROLLLINES,
            0,
            Some((&mut lines as *mut u32).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        if lines == u32::MAX {
            for _ in 0..steps.unsigned_abs() {
                self.scroll_preview(steps < 0);
            }
        } else if lines != 0 {
            let vertical = (-steps as isize).saturating_mul(lines as isize);
            SendMessageW(
                self.preview,
                EM_LINESCROLL,
                Some(WPARAM(0)),
                Some(LPARAM(vertical)),
            );
        }
    }
}
impl Drop for EmailPreview {
    fn drop(&mut self) {
        unsafe {
            clear_preview_contacts(self.preview);
            if IsWindow(Some(self.window)).as_bool() {
                let _ = DestroyWindow(self.window);
            }
        }
    }
}
struct WindowFrame {
    outer: RECT,
    visible: RECT,
}

impl WindowFrame {
    unsafe fn read(window: HWND) -> Result<Self> {
        let mut outer = RECT::default();
        GetWindowRect(window, &mut outer)?;
        let mut visible = RECT::default();
        // DWM excludes the invisible resize margins around the picker caption.
        if DwmGetWindowAttribute(
            window,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&raw mut visible).cast(),
            size_of::<RECT>() as u32,
        )
        .is_err()
            || visible.right <= visible.left
            || visible.bottom <= visible.top
            || visible.left < outer.left
            || visible.top < outer.top
            || visible.right > outer.right
            || visible.bottom > outer.bottom
        {
            visible = outer;
        }
        Ok(Self { outer, visible })
    }

    fn outer_for(self, visible: RECT) -> RECT {
        RECT {
            left: visible.left + self.outer.left - self.visible.left,
            top: visible.top + self.outer.top - self.visible.top,
            right: visible.right + self.outer.right - self.visible.right,
            bottom: visible.bottom + self.outer.bottom - self.visible.bottom,
        }
    }
}

struct PreviewPlacement {
    picker: Option<POINT>,
    preview: RECT,
}

fn preview_placement(
    picker: RECT,
    work: RECT,
    dpi: u32,
    allow_picker_move: bool,
) -> PreviewPlacement {
    let gap = scale(10, dpi);
    let work_width = work.right - work.left;
    let work_height = work.bottom - work.top;
    let picker_width = picker.right - picker.left;
    let height = (picker.bottom - picker.top).clamp(1, work_height.max(1));
    let width = scale(400, dpi).clamp(1, work_width.max(1));
    let minimum_width = scale(260, dpi).min(width);
    let right = work.right - picker.right - gap;
    let left = picker.left - work.left - gap;
    let top = picker
        .top
        .clamp(work.top, (work.bottom - height).max(work.top));
    let placement = |x, y, width, height, picker| PreviewPlacement {
        picker,
        preview: RECT {
            left: x,
            top: y,
            right: x + width,
            bottom: y + height,
        },
    };
    if right >= width || (right >= minimum_width && right >= left) {
        return placement(picker.right + gap, top, width.min(right), height, None);
    }
    if left >= minimum_width {
        let width = width.min(left);
        return placement(picker.left - gap - width, top, width, height, None);
    }

    let side_width = width.min(work_width - picker_width - gap);
    if allow_picker_move && side_width >= minimum_width {
        let x = work.left + (work_width - picker_width - gap - side_width) / 2;
        return placement(
            x + picker_width + gap,
            top,
            side_width,
            height,
            Some(POINT { x, y: picker.top }),
        );
    }

    let x = picker
        .left
        .clamp(work.left, (work.right - width).max(work.left));
    let below = work.bottom - picker.bottom - gap;
    let above = picker.top - work.top - gap;
    let stacked_height = height.min(work_height - height - gap);
    if allow_picker_move && stacked_height > below.max(above) {
        let y = work.top + (work_height - height - gap - stacked_height) / 2;
        return placement(
            x,
            y + height + gap,
            width,
            stacked_height,
            Some(POINT { x: picker.left, y }),
        );
    }
    if below >= above {
        placement(
            x,
            picker.bottom + gap.min((below + gap - 1).max(0)),
            width,
            height.min(below).max(1),
            None,
        )
    } else {
        let height = height.min(above).max(1);
        placement(
            x,
            picker.top - gap.min((above + gap - 1).max(0)) - height,
            width,
            height,
            None,
        )
    }
}

unsafe fn fit_preview(window: HWND, dpi: u32) -> Result<()> {
    let edit = GetDlgItem(Some(window), MAIL_PREVIEW as i32)?;
    let mut client = RECT::default();
    GetClientRect(window, &mut client)?;
    let padding = scale(12, dpi).min((client.right.min(client.bottom) / 4).max(0));
    SetWindowPos(
        edit,
        None,
        padding,
        padding,
        (client.right - 2 * padding).max(1),
        (client.bottom - 2 * padding).max(1),
        SWP_NOZORDER | SWP_NOACTIVATE,
    )
}

unsafe fn reflow_preview(window: HWND, _: &WindowLayout, _: u32, dpi: u32) {
    if let Ok(edit) = GetDlgItem(Some(window), MAIL_PREVIEW as i32) {
        set_edit_margins(edit, dpi, 9);
    }
    let _ = fit_preview(window, dpi);
}
unsafe extern "system" fn procedure(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_SIZE => {
            let _ = fit_preview(hwnd, window_dpi(hwnd));
            DefWindowProcW(hwnd, msg, w, l)
        }
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_ACTIVATE if w.0 as u16 == WA_INACTIVE as u16 => {
            if let Ok(picker) = GetWindow(hwnd, GW_OWNER) {
                post_owner(picker, PICKER_DEACTIVATED, 0);
            }
            DefWindowProcW(hwnd, msg, w, l)
        }
        WM_NOTIFY if l.0 != 0 => {
            let notification = &*(l.0 as *const NMHDR);
            if notification.idFrom == MAIL_PREVIEW && notification.code == EN_LINK {
                let link = *(l.0 as *const ENLINK);
                let target = (notification.hwndFrom, link.chrg.cpMin, link.chrg.cpMax);
                match link.msg {
                    WM_LBUTTONDOWN => {
                        PREVIEW_LINK_PRESSED.set(Some(target));
                        return LRESULT(1);
                    }
                    WM_LBUTTONUP => {
                        if PREVIEW_LINK_PRESSED.take() == Some(target) {
                            open_preview_link(notification.hwndFrom, link.chrg);
                        }
                        return LRESULT(1);
                    }
                    WM_MOUSEMOVE => hover_preview_contact(notification.hwndFrom, link.chrg),
                    _ => {}
                }
            }
            DefWindowProcW(hwnd, msg, w, l)
        }
        _ => window_message(hwnd, msg, w, l, TextStyle::Normal, msg == WM_CTLCOLORSTATIC),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT {
            left,
            top,
            right,
            bottom,
        }
    }

    #[test]
    fn preview_matches_visible_edges_even_when_windows_have_different_resize_margins() {
        let picker = WindowFrame {
            outer: rect(93, 100, 787, 527),
            visible: rect(100, 100, 780, 520),
        };
        let preview = WindowFrame {
            outer: rect(10, 10, 412, 432),
            visible: rect(11, 11, 411, 430),
        };
        let placement = preview_placement(picker.visible, rect(0, 0, 1600, 900), 96, false);
        assert_eq!(placement.preview, rect(790, 100, 1190, 520));
        assert_eq!(
            preview.outer_for(placement.preview),
            rect(789, 99, 1191, 522)
        );
    }

    #[test]
    fn preview_aligns_with_the_picker_on_either_side() {
        let work = rect(-1600, 0, 0, 900);
        let picker = rect(-1500, 100, -820, 520);
        let placement = preview_placement(picker, work, 96, true);
        assert!(placement.picker.is_none());
        assert_eq!(placement.preview, rect(-810, 100, -410, 520));

        let picker = rect(-740, 100, -60, 520);
        let placement = preview_placement(picker, work, 96, true);
        assert!(placement.picker.is_none());
        assert_eq!(placement.preview, rect(-1150, 100, -750, 520));
    }

    #[test]
    fn preview_makes_room_on_first_show_and_stacks_when_the_monitor_is_narrow() {
        let picker = rect(300, 100, 980, 520);
        let placement = preview_placement(picker, rect(0, 0, 1280, 700), 96, true);
        assert_eq!(placement.preview.top, picker.top);
        assert_eq!(placement.preview.bottom, picker.bottom);
        assert!(placement.picker.is_none());
        assert_eq!(placement.preview.left, picker.right + 10);

        let picker = rect(240, 100, 920, 520);
        let placement = preview_placement(picker, rect(0, 0, 1160, 700), 96, true);
        let position = placement
            .picker
            .expect("initial placement should pair the windows");
        assert_eq!(placement.preview.left, position.x + 680 + 10);
        assert_eq!(placement.preview.bottom - placement.preview.top, 420);

        let placement = preview_placement(picker, rect(220, 0, 950, 700), 96, false);
        assert!(placement.picker.is_none());
        assert_eq!(placement.preview.top, picker.bottom + 10);
        assert!(placement.preview.bottom <= 700);
    }

    #[test]
    fn preview_contact_links_hide_addresses_and_cover_the_names() {
        let contact = |name: &str, address: Option<&str>| outlook::PreviewContact {
            name: name.into(),
            address: address.map(str::to_owned),
        };
        let mut message = outlook::Preview {
            sender: contact("Álvaro", Some("alvaro@example.com")),
            recipients: vec![
                contact("María 📨", Some("maria@example.com")),
                contact("Luis <luis@example.com>", None),
                contact("Display name only", None),
            ],
            cc: Vec::new(),
            subject: "Invoice".into(),
            body: "Plain text".into(),
        };
        assert_eq!(
            render_mail_preview(&message).text,
            "From: Álvaro\rTo: María 📨; Luis; Display name only\rSubject: Invoice\r\rPlain text"
        );
        message.cc = vec![
            contact("Lucía", Some("lucia@example.com")),
            contact("Cc display name only", None),
        ];
        let preview = render_mail_preview(&message);
        assert_eq!(
            preview.text,
            "From: Álvaro\rTo: María 📨; Luis; Display name only\rCc: Lucía; Cc display name only\rSubject: Invoice\r\rPlain text"
        );
        let utf16: Vec<_> = preview.text.encode_utf16().collect();
        let contacts: Vec<_> = preview
            .contacts
            .iter()
            .map(|link| {
                let name = String::from_utf16_lossy(
                    &utf16[link.range.start as usize..link.range.end as usize],
                );
                (name, link.address.as_str())
            })
            .collect();
        assert_eq!(
            contacts,
            [
                ("Álvaro".into(), "alvaro@example.com"),
                ("María 📨".into(), "maria@example.com"),
                ("Luis".into(), "luis@example.com"),
                ("Lucía".into(), "lucia@example.com"),
            ]
        );
    }

    #[test]
    fn preview_link_targets_only_open_web_and_plain_email_addresses() {
        assert_eq!(
            preview_link_target("https://example.com/report").as_deref(),
            Some("https://example.com/report")
        );
        assert_eq!(
            preview_link_target("www.example.com").as_deref(),
            Some("https://www.example.com")
        );
        assert_eq!(
            preview_link_target("a.b+invoices@example.com").as_deref(),
            Some("mailto:a.b+invoices@example.com")
        );
        for value in [
            "a.b",
            "file:///C:/test.txt",
            "javascript:alert(1)",
            "a@invalid",
            "mailto:a@example.com?body=surprise",
        ] {
            assert!(preview_link_target(value).is_none(), "{value}");
        }
    }
}
