use crate::{
    config::{Appearance, Theme},
    overlay::wide,
};
use std::{cell::Cell, mem::size_of};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::{
            Dwm::{DWMWA_CAPTION_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute},
            Gdi::*,
        },
        System::{
            LibraryLoader::GetModuleHandleW,
            SystemServices::{SS_NOTIFY, SS_OWNERDRAW},
        },
        UI::{
            Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
            Controls::{DRAWITEMSTRUCT, EM_SETLIMITTEXT, ODS_FOCUS, ODS_SELECTED},
            Input::KeyboardAndMouse::{GetFocus, IsWindowEnabled},
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::*,
        },
    },
    core::{PCWSTR, Result, w},
};

const UI_FONT: &str = "Segoe UI Variable";
pub(crate) struct Palette {
    pub(crate) background: COLORREF,
    pub(crate) field: COLORREF,
    pub(crate) border: COLORREF,
    pub(crate) selected: COLORREF,
    pub(crate) text: COLORREF,
    pub(crate) muted: COLORREF,
    pub(crate) status: COLORREF,
    pub(crate) checked: COLORREF,
    pub(crate) check_border: COLORREF,
    pub(crate) check_idle: COLORREF,
}

const DARK: Palette = Palette {
    background: rgb(15, 20, 32),
    field: rgb(27, 38, 55),
    border: rgb(56, 73, 99),
    selected: rgb(38, 57, 78),
    text: rgb(255, 255, 255),
    muted: rgb(173, 192, 214),
    status: rgb(0, 210, 255),
    checked: rgb(18, 54, 72),
    check_border: rgb(0, 210, 255),
    check_idle: rgb(102, 125, 152),
};
const LIGHT: Palette = Palette {
    background: rgb(242, 242, 242),
    field: rgb(255, 255, 255),
    border: rgb(182, 182, 182),
    selected: rgb(220, 220, 220),
    text: rgb(25, 38, 51),
    muted: rgb(70, 87, 104),
    status: rgb(0, 105, 132),
    checked: rgb(216, 245, 253),
    check_border: rgb(0, 122, 153),
    check_idle: rgb(114, 132, 150),
};
pub(crate) const ACCENT_DARK: COLORREF = rgb(15, 20, 32);
const RUST_ORANGE: COLORREF = rgb(224, 90, 38);
pub(crate) const EDIT_FRAME_FIRST: usize = 500;
const BUTTON_BEHAVIOR: usize = 1;
const CHECKBOX_STYLE: usize = 1;
pub(crate) const CAPTION_EX: WINDOW_EX_STYLE =
    WINDOW_EX_STYLE(WS_EX_CONTROLPARENT.0 | WS_EX_APPWINDOW.0);

thread_local! {
    static THEME: Cell<Theme> = const { Cell::new(Theme::Dark) };
    static DARK_BRUSHES: (HBRUSH, HBRUSH) = unsafe { (CreateSolidBrush(DARK.background), CreateSolidBrush(DARK.field)) };
    static LIGHT_BRUSHES: (HBRUSH, HBRUSH) = unsafe { (CreateSolidBrush(LIGHT.background), CreateSolidBrush(LIGHT.field)) };
    static ACCENT: Cell<COLORREF> = const { Cell::new(rgb(255, 106, 40)) };
}

pub(crate) fn palette() -> &'static Palette {
    match THEME.get() {
        Theme::Dark => &DARK,
        Theme::Light => &LIGHT,
    }
}

pub(crate) fn surface_brush(field: bool) -> HBRUSH {
    let brushes = match THEME.get() {
        Theme::Dark => &DARK_BRUSHES,
        Theme::Light => &LIGHT_BRUSHES,
    };
    brushes.with(|&(background, edit)| if field { edit } else { background })
}

pub(crate) unsafe fn register_window(
    instance: HINSTANCE,
    icon: HICON,
    class: PCWSTR,
    procedure: WNDPROC,
) -> Result<()> {
    if RegisterClassW(&WNDCLASSW {
        hInstance: instance,
        lpfnWndProc: procedure,
        lpszClassName: class,
        hIcon: icon,
        hCursor: LoadCursorW(None, IDC_ARROW)?,
        ..Default::default()
    }) == 0
    {
        return Err(windows::core::Error::from_thread());
    }
    Ok(())
}

pub unsafe fn apply_appearance(appearance: &Appearance, window: Option<HWND>) {
    THEME.set(appearance.theme);
    let rgb = appearance.button_rgb();
    ACCENT.set(COLORREF(rgb.swap_bytes() >> 8));
    if let Some(window) = window {
        refresh_theme(window);
    }
}

pub(crate) unsafe fn set_caption_theme(window: HWND) {
    let high_contrast = high_contrast();
    let dark = i32::from(THEME.get() == Theme::Dark && !high_contrast);
    let _ = DwmSetWindowAttribute(
        window,
        DWMWA_USE_IMMERSIVE_DARK_MODE,
        (&dark as *const i32).cast(),
        size_of::<i32>() as u32,
    );
    let caption = if THEME.get() == Theme::Light && !high_contrast {
        LIGHT.background
    } else {
        COLORREF(0xffff_ffff)
    };
    let _ = DwmSetWindowAttribute(
        window,
        DWMWA_CAPTION_COLOR,
        (&caption as *const COLORREF).cast(),
        size_of::<COLORREF>() as u32,
    );
}

pub(crate) unsafe fn refresh_theme(window: HWND) {
    if !IsWindow(Some(window)).as_bool() {
        return;
    }
    set_caption_theme(window);
    let _ = RedrawWindow(
        Some(window),
        None,
        None,
        RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN,
    );
}

#[derive(Clone, Copy)]
pub(crate) struct Layout<'a> {
    pub(crate) window: HWND,
    pub(crate) instance: HINSTANCE,
    pub(crate) dpi: u32,
    pub(crate) layout: &'a WindowLayout,
    pub(crate) page: Option<usize>,
}

impl Layout<'_> {
    pub(crate) fn page(&self, page: usize) -> Self {
        Self {
            page: Some(page),
            ..*self
        }
    }

    pub(crate) unsafe fn check(
        &self,
        id: usize,
        text: &str,
        rect: [i32; 4],
        enabled: bool,
    ) -> Result<HWND> {
        let button = self.child(
            w!("BUTTON"),
            id,
            text,
            rect,
            WS_EX_LEFT,
            WS_TABSTOP | WINDOW_STYLE(BS_AUTOCHECKBOX as u32),
            0,
        )?;
        let _ = SetWindowSubclass(
            button,
            Some(button_behavior),
            BUTTON_BEHAVIOR,
            CHECKBOX_STYLE,
        );
        set_check(button, enabled);
        Ok(button)
    }
    pub(crate) unsafe fn label(
        &self,
        id: usize,
        text: &str,
        rect: [i32; 4],
        font: usize,
    ) -> Result<HWND> {
        self.child(
            w!("STATIC"),
            id,
            text,
            rect,
            WS_EX_LEFT,
            WINDOW_STYLE(0),
            font,
        )
    }

    pub(crate) unsafe fn edit(
        &self,
        id: usize,
        text: &str,
        rect: [i32; 4],
        limit: usize,
    ) -> Result<HWND> {
        let frame = self.child(
            w!("STATIC"),
            EDIT_FRAME_FIRST + id,
            "",
            rect,
            WS_EX_LEFT,
            WS_CLIPSIBLINGS | WINDOW_STYLE(SS_OWNERDRAW.0 | SS_NOTIFY.0),
            2,
        )?;
        let alignment = if self.page.is_some() {
            ES_CENTER
        } else {
            ES_LEFT
        };
        let edit = self.child(
            w!("EDIT"),
            id,
            text,
            rect,
            WS_EX_LEFT,
            WS_TABSTOP | WS_CLIPSIBLINGS | WINDOW_STYLE((ES_AUTOHSCROLL | alignment) as u32),
            2,
        )?;
        place_centered_edit(edit, rect.map(|value| scale(value, self.dpi)), self.dpi)?;
        self.layout.center_edit(edit);
        SetWindowPos(
            frame,
            Some(edit),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        )?;
        SendMessageW(edit, EM_SETLIMITTEXT, Some(WPARAM(limit)), None);
        set_edit_margins(edit, self.dpi, 9);
        Ok(edit)
    }

    pub(crate) unsafe fn button(&self, id: usize, text: &str, rect: [i32; 4]) -> Result<HWND> {
        let button = self.child(
            w!("BUTTON"),
            id,
            text,
            rect,
            WS_EX_LEFT,
            WS_TABSTOP | WINDOW_STYLE(BS_OWNERDRAW as u32),
            0,
        )?;
        let _ = SetWindowSubclass(button, Some(button_behavior), BUTTON_BEHAVIOR, 0);
        Ok(button)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) unsafe fn child(
        &self,
        class: PCWSTR,
        id: usize,
        text: &str,
        rect: [i32; 4],
        ex: WINDOW_EX_STYLE,
        style: WINDOW_STYLE,
        font: usize,
    ) -> Result<HWND> {
        let [x, y, w, h] = rect.map(|v| scale(v, self.dpi));
        let control = CreateWindowExW(
            ex,
            class,
            PCWSTR(wide(text).as_ptr()),
            WS_CHILD | WS_VISIBLE | style,
            x,
            y,
            w,
            h,
            Some(self.window),
            Some(HMENU(self.page.map_or(id, |page| page + id) as *mut _)),
            Some(self.instance),
            None,
        )?;
        self.layout.add_control(control, rect, font);
        Ok(control)
    }
}

unsafe fn hand_cursor() -> bool {
    if let Ok(cursor) = LoadCursorW(None, IDC_HAND) {
        SetCursor(Some(cursor));
        true
    } else {
        false
    }
}

unsafe extern "system" fn button_behavior(
    window: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    id: usize,
    style: usize,
) -> LRESULT {
    if msg == WM_NCDESTROY {
        let _ = RemoveWindowSubclass(window, Some(button_behavior), id);
        return DefSubclassProc(window, msg, w, l);
    }
    if msg == WM_SETCURSOR
        && l.0 as u16 == HTCLIENT as u16
        && IsWindowEnabled(window).as_bool()
        && hand_cursor()
    {
        return LRESULT(1);
    }
    if style == CHECKBOX_STYLE && matches!(msg, WM_PAINT | WM_PRINTCLIENT) && !high_contrast() {
        if msg == WM_PAINT {
            let mut paint = PAINTSTRUCT::default();
            let dc = BeginPaint(window, &mut paint);
            if !dc.is_invalid() {
                draw_checkbox(window, dc);
            }
            let _ = EndPaint(window, &paint);
            return LRESULT(0);
        }
        if msg == WM_PRINTCLIENT && w.0 != 0 {
            draw_checkbox(window, HDC(w.0 as *mut _));
            return LRESULT(0);
        }
    }
    let result = DefSubclassProc(window, msg, w, l);
    if style == CHECKBOX_STYLE
        && matches!(
            msg,
            BM_SETCHECK
                | BM_SETSTATE
                | WM_SETFOCUS
                | WM_KILLFOCUS
                | WM_ENABLE
                | WM_LBUTTONUP
                | WM_KEYUP
                | WM_THEMECHANGED
                | WM_SYSCOLORCHANGE
        )
    {
        let _ = InvalidateRect(Some(window), None, false);
    }
    result
}

pub(crate) unsafe fn high_contrast() -> bool {
    let mut settings = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    SystemParametersInfoW(
        SPI_GETHIGHCONTRAST,
        settings.cbSize,
        Some((&mut settings as *mut HIGHCONTRASTW).cast()),
        SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
    )
    .is_ok()
        && settings.dwFlags.0 & HCF_HIGHCONTRASTON.0 != 0
}

unsafe fn draw_checkbox(window: HWND, dc: HDC) {
    let mut client = RECT::default();
    if GetClientRect(window, &mut client).is_err() {
        return;
    }
    let palette = palette();
    FillRect(dc, &client, surface_brush(false));
    let dpi = window_dpi(window);
    let scale = |n| (n * dpi as i32 + 48) / 96;
    let side = scale(18);
    let x = scale(1);
    let y = (client.bottom - side) / 2;
    let active = checked(window);
    let enabled = IsWindowEnabled(window).as_bool();
    let focused = GetFocus() == window
        && SendMessageW(window, WM_QUERYUISTATE, None, None).0 as u32 & UISF_HIDEFOCUS == 0;
    let fill = if active && enabled {
        palette.checked
    } else {
        palette.field
    };
    let edge = if focused {
        palette.text
    } else if active && enabled {
        palette.check_border
    } else {
        palette.check_idle
    };
    let brush = CreateSolidBrush(fill);
    let pen = CreatePen(PS_SOLID, scale(1), edge);
    let old_brush = SelectObject(dc, brush.into());
    let old_pen = SelectObject(dc, pen.into());
    let _ = RoundRect(dc, x, y, x + side, y + side, scale(4), scale(4));
    SelectObject(dc, old_pen);
    SelectObject(dc, old_brush);
    let _ = DeleteObject(pen.into());
    let _ = DeleteObject(brush.into());
    if active {
        let icon_font = font("Segoe UI Symbol", scale(15), FW_SEMIBOLD.0);
        if !icon_font.is_invalid() {
            let old = SelectObject(dc, icon_font.into());
            let mut glyph = [0x2713];
            let mut square = RECT {
                left: x,
                top: y,
                right: x + side,
                bottom: y + side,
            };
            SetBkMode(dc, TRANSPARENT);
            SetTextColor(
                dc,
                if enabled {
                    palette.status
                } else {
                    palette.muted
                },
            );
            DrawTextW(
                dc,
                &mut glyph,
                &mut square,
                DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
            );
            SelectObject(dc, old);
            let _ = DeleteObject(icon_font.into());
        }
    }
    let font = SendMessageW(window, WM_GETFONT, None, None);
    let old_font = if font.0 != 0 {
        Some(SelectObject(dc, HGDIOBJ(font.0 as *mut _)))
    } else {
        None
    };
    let mut text: Vec<_> = read_text(window).encode_utf16().collect();
    let mut label = RECT {
        left: scale(26),
        ..client
    };
    SetBkMode(dc, TRANSPARENT);
    SetTextColor(dc, if enabled { palette.text } else { palette.muted });
    DrawTextW(
        dc,
        &mut text,
        &mut label,
        DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
    );
    if let Some(old_font) = old_font {
        SelectObject(dc, old_font);
    }
}

pub(crate) unsafe fn post_owner(window: HWND, msg: u32, extra: isize) {
    if let Ok(owner) = GetWindow(window, GW_OWNER) {
        let _ = PostMessageW(Some(owner), msg, WPARAM(window.0 as usize), LPARAM(extra));
    }
}

pub(crate) unsafe fn draw_edit_frame(item: &DRAWITEMSTRUCT) {
    FillRect(item.hDC, &item.rcItem, surface_brush(true));
    let border = CreateSolidBrush(palette().border);
    FrameRect(item.hDC, &item.rcItem, border);
    let _ = DeleteObject(border.into());
}
#[derive(Default)]
pub(crate) struct ButtonStyle {
    pub primary: bool,
    pub navigation: bool,
    pub active_page: bool,
    pub active_parent: bool,
    pub symbol: Option<&'static [u8; 64 * 64]>,
    pub icon: Option<usize>,
    pub wide_icon: bool,
}
pub(crate) unsafe fn draw_button(window: HWND, item: &DRAWITEMSTRUCT, style: ButtonStyle) {
    let pressed = item.itemState.0 & ODS_SELECTED.0 != 0;
    let ButtonStyle {
        primary,
        navigation,
        active_page,
        active_parent,
        symbol,
        icon,
        wide_icon,
    } = style;
    let accent = ACCENT.get();
    let palette = palette();
    let [r, g, b, _] = accent.0.to_le_bytes();
    let pressed_accent = |channel: u8| (u16::from(channel) * 9 / 10) as u8;
    let background = if primary && pressed {
        if accent == rgb(255, 106, 40) {
            RUST_ORANGE
        } else {
            rgb(pressed_accent(r), pressed_accent(g), pressed_accent(b))
        }
    } else if primary {
        accent
    } else if pressed || active_page || active_parent {
        palette.selected
    } else {
        palette.field
    };
    let outline = CreateSolidBrush(palette.border);
    let fill = CreateSolidBrush(background);
    FillRect(item.hDC, &item.rcItem, fill);
    if active_page {
        let stripe = CreateSolidBrush(accent);
        let mark = RECT {
            right: item.rcItem.left + scale(3, window_dpi(window)),
            ..item.rcItem
        };
        FillRect(item.hDC, &mark, stripe);
        let _ = DeleteObject(stripe.into());
    } else if !primary && !navigation {
        FrameRect(item.hDC, &item.rcItem, outline);
    }
    let _ = DeleteObject(fill.into());
    let _ = DeleteObject(outline.into());
    let mut rect = item.rcItem;
    let accent_luminance = luminance(background.0.swap_bytes() >> 8);
    let dark_luminance = luminance(ACCENT_DARK.0.swap_bytes() >> 8);
    let primary_text = if (accent_luminance + 0.05) / (dark_luminance + 0.05)
        >= 1.05 / (accent_luminance + 0.05)
    {
        ACCENT_DARK
    } else {
        DARK.text
    };
    if item.itemState.0 & ODS_FOCUS.0 != 0 {
        let _ = InflateRect(&mut rect, -3, -3);
        let outline = CreateSolidBrush(if primary { primary_text } else { palette.muted });
        FrameRect(item.hDC, &rect, outline);
        let _ = DeleteObject(outline.into());
    }
    if let Some(mask) = symbol {
        let color = if IsWindowEnabled(item.hwndItem).as_bool() {
            palette.text
        } else {
            palette.muted
        };
        draw_button_symbol(item, item.rcItem, color, background, mask);
        return;
    }
    let caption = read_text(item.hwndItem);
    let mut label: Vec<_> = caption.encode_utf16().collect();
    let font = SendMessageW(item.hwndItem, WM_GETFONT, None, None);
    let previous = if font.0 != 0 {
        Some(SelectObject(item.hDC, HGDIOBJ(font.0 as *mut _)))
    } else {
        None
    };
    SetBkMode(item.hDC, TRANSPARENT);
    SetTextColor(item.hDC, if primary { primary_text } else { palette.text });
    let mut left_aligned = navigation;
    let dpi = window_dpi(window) as i32;
    let scale = |n| (n * dpi + 48) / 96;
    // The Google asset places the G in the center third of its transparent canvas.
    let size = scale(18);
    let render_size = if wide_icon { scale(50) } else { size };
    if let Some(icon) = icon
        && let Ok(module) = GetModuleHandleW(None)
        && let Ok(image) = LoadImageW(
            Some(HINSTANCE(module.0)),
            PCWSTR(icon as *const u16),
            IMAGE_ICON,
            render_size,
            render_size,
            LR_SHARED,
        )
    {
        let inset = (render_size - size) / 2;
        let x = item.rcItem.left + scale(12);
        let y = item.rcItem.top + (item.rcItem.bottom - item.rcItem.top - size) / 2;
        let _ = DrawIconEx(
            item.hDC,
            x - inset,
            y - inset,
            HICON(image.0),
            render_size,
            render_size,
            0,
            None,
            DI_NORMAL,
        );
        rect.left = x + size + scale(10);
        left_aligned = true;
    } else if navigation {
        rect.left += scale(12);
    }
    DrawTextW(
        item.hDC,
        &mut label,
        &mut rect,
        (if left_aligned { DT_LEFT } else { DT_CENTER }) | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    if let Some(previous) = previous {
        SelectObject(item.hDC, previous);
    }
}

pub(crate) unsafe fn draw_button_symbol(
    item: &DRAWITEMSTRUCT,
    rect: RECT,
    foreground: COLORREF,
    background: COLORREF,
    mask: &[u8; 64 * 64],
) {
    const MASK_SIZE: usize = 64;
    let dpi = window_dpi(item.hwndItem);
    let size = (((16 * dpi + 48) / 96) as usize).min(MASK_SIZE);
    let mut pixels = Vec::<u32>::with_capacity(size * size);
    for y in 0..size {
        let rows = y * MASK_SIZE / size..(y + 1) * MASK_SIZE / size;
        for x in 0..size {
            let left = x * MASK_SIZE / size;
            let right = (x + 1) * MASK_SIZE / size;
            let samples = rows.len() * (right - left);
            let sum: u32 = rows
                .clone()
                .flat_map(|row| &mask[row * MASK_SIZE + left..row * MASK_SIZE + right])
                .map(|&alpha| u32::from(alpha))
                .sum();
            let alpha = sum / samples as u32;
            let channel = |shift: u32| -> u32 {
                let fg = (foreground.0 >> shift) & 255;
                let bg = (background.0 >> shift) & 255;
                (fg * alpha + bg * (255 - alpha) + 127) / 255
            };
            pixels.push((channel(0) << 16) | (channel(8) << 8) | channel(16));
        }
    }
    let size = size as i32;
    let bitmap = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size,
            biHeight: -size,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    SetDIBitsToDevice(
        item.hDC,
        (rect.left + rect.right - size) / 2,
        (rect.top + rect.bottom - size) / 2,
        size as u32,
        size as u32,
        0,
        0,
        0,
        size as u32,
        pixels.as_ptr().cast(),
        &bitmap,
        DIB_RGB_COLORS,
    );
}

pub(crate) unsafe fn read_text(window: HWND) -> String {
    let mut data = vec![0u16; GetWindowTextLengthW(window).max(0) as usize + 1];
    let count = GetWindowTextW(window, &mut data).max(0) as usize;
    String::from_utf16_lossy(&data[..count])
}

pub(crate) unsafe fn checked(window: HWND) -> bool {
    SendMessageW(window, BM_GETCHECK, None, None).0 != 0
}

pub(crate) unsafe fn set_check(window: HWND, value: bool) {
    SendMessageW(window, BM_SETCHECK, Some(WPARAM(usize::from(value))), None);
}

unsafe fn font(family: &str, height: i32, weight: u32) -> HFONT {
    CreateFontW(
        -height,
        0,
        0,
        0,
        weight as i32,
        0,
        0,
        0,
        DEFAULT_CHARSET,
        OUT_DEFAULT_PRECIS,
        CLIP_DEFAULT_PRECIS,
        CLEARTYPE_QUALITY,
        DEFAULT_PITCH.0 as u32,
        PCWSTR(wide(family).as_ptr()),
    )
}

pub(crate) const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF(r as u32 | ((g as u32) << 8) | ((b as u32) << 16))
}

pub(crate) fn luminance(color: u32) -> f64 {
    let channel = |shift| {
        let value = f64::from((color >> shift) & 0xffu32) / 255.0;
        if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
}

pub(crate) enum TextStyle {
    Normal,
    Muted,
    Status,
}
pub(crate) unsafe fn window_message(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    text: TextStyle,
    field: bool,
) -> LRESULT {
    match msg {
        WM_SETCURSOR if l.0 as u16 == HTCLOSE as u16 && hand_cursor() => LRESULT(1),
        WM_ERASEBKGND => {
            let mut client = RECT::default();
            if GetClientRect(hwnd, &mut client).is_ok() {
                FillRect(HDC(w.0 as *mut _), &client, surface_brush(false));
            }
            LRESULT(1)
        }
        WM_CTLCOLOREDIT | WM_CTLCOLORSTATIC | WM_CTLCOLORLISTBOX => {
            let dc = HDC(w.0 as *mut _);
            let colors = palette();
            SetTextColor(
                dc,
                match text {
                    TextStyle::Normal => colors.text,
                    TextStyle::Muted => colors.muted,
                    TextStyle::Status => colors.status,
                },
            );
            let field = field || msg != WM_CTLCOLORSTATIC;
            SetBkColor(
                dc,
                if field {
                    colors.field
                } else {
                    colors.background
                },
            );
            LRESULT(surface_brush(field).0 as isize)
        }
        _ => DefWindowProcW(hwnd, msg, w, l),
    }
}

pub(crate) const STATUS: usize = 13;
pub(crate) const HELP: usize = 14;
pub(crate) const CLOSE: usize = 2;

mod dpi;
use dpi::place_centered_edit;
pub(crate) use dpi::{
    PICKER_FONTS, PREVIEW_FONTS, SETTINGS_FONTS, SHORTCUT_FONTS, WindowLayout, rescale, scale,
    set_edit_margins, window_dpi,
};

pub(crate) fn theme() -> Theme {
    THEME.get()
}
