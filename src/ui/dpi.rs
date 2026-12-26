use super::{UI_FONT, font};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Gdi::{
            DeleteObject, FW_NORMAL, FW_SEMIBOLD, GetDC, GetTextMetricsW, HFONT, HGDIOBJ,
            RDW_ALLCHILDREN, RDW_ERASE, RDW_INVALIDATE, RedrawWindow, ReleaseDC, SelectObject,
            TEXTMETRICW,
        },
        UI::{
            Controls::EM_SETMARGINS,
            HiDpi::GetDpiForWindow,
            Shell::{DefSubclassProc, GetWindowSubclass, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::*,
        },
    },
    core::{Error, Result},
};

const DPI_SUBCLASS: usize = 0x494458;

#[derive(Clone, Copy)]
pub(crate) struct FontStyle {
    family: &'static str,
    half_pixels: i32,
    weight: u32,
}

impl FontStyle {
    const fn new(pixels: i32, weight: u32) -> Self {
        Self {
            family: UI_FONT,
            half_pixels: pixels * 2,
            weight,
        }
    }

    fn height(self, dpi: u32) -> i32 {
        // Keep the search footer's existing 12.5 px rounding, with ties down.
        (self.half_pixels * dpi as i32 + 96 - self.half_pixels % 2) / 192
    }
}

const BODY: FontStyle = FontStyle::new(14, FW_NORMAL.0);
const HEADING: FontStyle = FontStyle::new(25, FW_SEMIBOLD.0);
const SMALL: FontStyle = FontStyle::new(12, FW_NORMAL.0);
pub(crate) const SETTINGS_FONTS: &[FontStyle] = &[
    BODY,
    HEADING,
    FontStyle::new(15, FW_NORMAL.0),
    SMALL,
    FontStyle {
        family: "Consolas",
        ..FontStyle::new(15, FW_NORMAL.0)
    },
];
pub(crate) const SHORTCUT_FONTS: &[FontStyle] = &[BODY, HEADING, BODY, SMALL];
pub(crate) const PICKER_FONTS: &[FontStyle] = &[
    BODY,
    FontStyle::new(24, FW_SEMIBOLD.0),
    FontStyle::new(16, FW_NORMAL.0),
    FontStyle {
        half_pixels: 25,
        ..SMALL
    },
];
pub(crate) const PREVIEW_FONTS: &[FontStyle] = &[BODY];

pub(crate) unsafe fn window_dpi(window: HWND) -> u32 {
    let root = GetAncestor(window, GA_ROOT);
    let mut state = 0;
    if GetWindowSubclass(root, Some(window_proc), DPI_SUBCLASS, Some(&mut state)).as_bool()
        && state != 0
    {
        return (*(state as *const WindowLayout)).dpi.get();
    }
    GetDpiForWindow(window).max(96)
}

pub(crate) fn scale(value: i32, dpi: u32) -> i32 {
    rescale(value, 96, dpi)
}

pub(crate) fn rescale(value: i32, from: u32, to: u32) -> i32 {
    let magnitude =
        (i64::from(value).abs() * i64::from(to) + i64::from(from) / 2) / i64::from(from);
    (magnitude * i64::from(value.signum())) as i32
}

struct Fonts(Vec<HFONT>);

impl Fonts {
    unsafe fn create(styles: &[FontStyle], dpi: u32) -> Self {
        Self(
            styles
                .iter()
                .map(|style| font(style.family, style.height(dpi), style.weight))
                .collect(),
        )
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        for &font in self.0.iter().filter(|font| !font.is_invalid()) {
            let _ = unsafe { DeleteObject(font.into()) };
        }
    }
}

#[derive(Clone, Copy)]
struct Control {
    window: HWND,
    rect: [i32; 4],
    font: usize,
    centered_edit: bool,
}

type Reflow = unsafe fn(HWND, &WindowLayout, u32, u32);

pub(crate) struct WindowLayout {
    dpi: Cell<u32>,
    fonts: RefCell<Fonts>,
    styles: &'static [FontStyle],
    controls: RefCell<Vec<Control>>,
    reflow: Option<Reflow>,
}

impl WindowLayout {
    pub(crate) unsafe fn install(
        window: HWND,
        dpi: u32,
        styles: &'static [FontStyle],
        reflow: Option<Reflow>,
    ) -> Result<Rc<Self>> {
        let layout = Rc::new(Self {
            dpi: Cell::new(dpi),
            fonts: RefCell::new(Fonts::create(styles, dpi)),
            styles,
            controls: RefCell::new(Vec::new()),
            reflow,
        });
        let attached = Rc::into_raw(Rc::clone(&layout));
        if !SetWindowSubclass(window, Some(window_proc), DPI_SUBCLASS, attached as usize).as_bool()
        {
            drop(Rc::from_raw(attached));
            return Err(Error::from_thread());
        }
        Ok(layout)
    }

    pub(super) unsafe fn add_control(&self, window: HWND, rect: [i32; 4], font: usize) {
        self.controls.borrow_mut().push(Control {
            window,
            rect,
            font,
            centered_edit: false,
        });
        self.apply_font(window, font);
    }

    pub(super) fn center_edit(&self, window: HWND) {
        if let Some(control) = self
            .controls
            .borrow_mut()
            .iter_mut()
            .rev()
            .find(|c| c.window == window)
        {
            control.centered_edit = true;
        }
    }

    pub(crate) fn rect(&self, window: HWND) -> Option<[i32; 4]> {
        self.controls
            .borrow()
            .iter()
            .find(|c| c.window == window)
            .map(|c| c.rect)
    }

    unsafe fn apply_font(&self, window: HWND, font: usize) {
        let font = self.fonts.borrow().0[font];
        SendMessageW(
            window,
            WM_SETFONT,
            Some(WPARAM(font.0 as usize)),
            Some(LPARAM(1)),
        );
    }

    unsafe fn change_dpi(&self, window: HWND, dpi: u32, suggested: RECT) {
        let old_dpi = self.dpi.replace(dpi);
        if dpi == old_dpi {
            return;
        }

        // Recreate type from its original sizes and lay out the existing controls in DIPs.
        // Leave the previous fonts alive until all of their controls have switched over.
        let old_fonts = self.fonts.replace(Fonts::create(self.styles, dpi));
        let controls = self.controls.borrow().clone();
        let _ = SetWindowPos(
            window,
            None,
            suggested.left,
            suggested.top,
            suggested.right - suggested.left,
            suggested.bottom - suggested.top,
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
        );
        for control in controls {
            if self.dpi.get() != dpi || !IsWindow(Some(window)).as_bool() {
                return;
            }
            if !IsWindow(Some(control.window)).as_bool() {
                continue;
            }
            self.apply_font(control.window, control.font);
            let rect = control.rect.map(|value| scale(value, dpi));
            if control.centered_edit {
                let _ = place_centered_edit(control.window, rect, dpi);
                set_edit_margins(control.window, dpi, 9);
            } else {
                let [x, y, width, height] = rect;
                let _ = SetWindowPos(
                    control.window,
                    None,
                    x,
                    y,
                    width,
                    height,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        }
        if let Some(reflow) = self.reflow {
            reflow(window, self, old_dpi, dpi);
        }
        drop(old_fonts);
        let _ = RedrawWindow(
            Some(window),
            None,
            None,
            RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN,
        );
    }
}

pub(super) unsafe fn place_centered_edit(
    window: HWND,
    [x, y, width, height]: [i32; 4],
    dpi: u32,
) -> Result<()> {
    let border = scale(1, dpi);
    let available = (height - 2 * border).max(1);
    let font = SendMessageW(window, WM_GETFONT, None, None);
    let dc = GetDC(Some(window));
    let previous = SelectObject(dc, HGDIOBJ(font.0 as *mut _));
    let mut metrics = TEXTMETRICW::default();
    let line_height = if GetTextMetricsW(dc, &mut metrics).as_bool() {
        metrics.tmHeight.min(available)
    } else {
        available
    };
    SelectObject(dc, previous);
    ReleaseDC(Some(window), dc);
    SetWindowPos(
        window,
        None,
        x + border,
        y + (height - line_height) / 2,
        (width - 2 * border).max(1),
        line_height,
        SWP_NOZORDER | SWP_NOACTIVATE,
    )
}

pub(crate) unsafe fn set_edit_margins(edit: HWND, dpi: u32, right: i32) {
    let margins = scale(9, dpi) | (scale(right, dpi) << 16);
    SendMessageW(
        edit,
        EM_SETMARGINS,
        Some(WPARAM(3)),
        Some(LPARAM(margins as isize)),
    );
}

unsafe extern "system" fn window_proc(
    window: HWND,
    message: u32,
    w: WPARAM,
    l: LPARAM,
    id: usize,
    data: usize,
) -> LRESULT {
    let state = data as *const WindowLayout;
    match message {
        WM_DPICHANGED if l.0 != 0 && w.0 as u16 != 0 => {
            // Keep the layout alive even if resizing dispatches a nested window message.
            Rc::increment_strong_count(state);
            let layout = Rc::from_raw(state);
            layout.change_dpi(window, u32::from(w.0 as u16), *(l.0 as *const RECT));
            LRESULT(0)
        }
        WM_NCDESTROY => {
            let _ = RemoveWindowSubclass(window, Some(window_proc), id);
            let layout = Rc::from_raw(state);
            let result = DefSubclassProc(window, message, w, l);
            drop(layout);
            result
        }
        _ => DefSubclassProc(window, message, w, l),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dpi_message_resizes_native_controls_without_recreating_them() {
        use crate::ui::{Layout, read_text};
        use windows::{
            Win32::{
                Foundation::HINSTANCE,
                Graphics::Gdi::{GetObjectW, LOGFONTW},
                System::LibraryLoader::GetModuleHandleW,
                UI::Controls::InitCommonControls,
            },
            core::w,
        };

        struct TestWindow(HWND);
        impl Drop for TestWindow {
            fn drop(&mut self) {
                let _ = unsafe { DestroyWindow(self.0) };
            }
        }

        unsafe {
            InitCommonControls();
            let instance = HINSTANCE(GetModuleHandleW(None).unwrap().0);
            let window = TestWindow(
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("STATIC"),
                    w!("DPI layout test"),
                    WS_POPUP,
                    10,
                    10,
                    320,
                    220,
                    None,
                    None,
                    Some(instance),
                    None,
                )
                .unwrap(),
            );
            let state = WindowLayout::install(window.0, 96, SETTINGS_FONTS, None).unwrap();
            let layout = Layout {
                window: window.0,
                instance,
                dpi: 96,
                layout: &state,
                page: None,
            };
            let button = layout.button(1, "Save", [20, 84, 74, 30]).unwrap();
            let edit = layout
                .edit(20, "Unsaved text", [20, 36, 140, 27], 100)
                .unwrap();

            for dpi in [144, 192, 96] {
                let suggested = RECT {
                    left: 10,
                    top: 10,
                    right: 10 + scale(320, dpi),
                    bottom: 10 + scale(220, dpi),
                };
                SendMessageW(
                    window.0,
                    WM_DPICHANGED,
                    Some(WPARAM((dpi | (dpi << 16)) as usize)),
                    Some(LPARAM((&suggested as *const RECT) as isize)),
                );
                assert_eq!(window_dpi(edit), dpi);
                assert_eq!(GetDlgItem(Some(window.0), 20).unwrap(), edit);
                assert_eq!(read_text(edit), "Unsaved text");
                let mut outer = RECT::default();
                let mut bounds = RECT::default();
                GetWindowRect(window.0, &mut outer).unwrap();
                GetWindowRect(button, &mut bounds).unwrap();
                assert_eq!(outer, suggested);
                assert_eq!(
                    [
                        bounds.left - outer.left,
                        bounds.top - outer.top,
                        bounds.right - bounds.left,
                        bounds.bottom - bounds.top
                    ],
                    [20, 84, 74, 30].map(|value| scale(value, dpi))
                );
                let handle = SendMessageW(edit, WM_GETFONT, None, None);
                let mut font = LOGFONTW::default();
                assert_ne!(
                    GetObjectW(
                        HGDIOBJ(handle.0 as *mut _),
                        size_of::<LOGFONTW>() as i32,
                        Some((&mut font as *mut LOGFONTW).cast())
                    ),
                    0
                );
                assert_eq!(font.lfHeight, -scale(15, dpi));
            }
        }
    }
    #[test]
    fn layout_uses_original_coordinates_and_preserves_typography() {
        let initial = [22, 16, 636, 32];
        assert_eq!(initial.map(|value| scale(value, 144)), [33, 24, 954, 48]);
        assert_eq!(initial.map(|value| scale(value, 192)), [44, 32, 1272, 64]);
        assert_eq!(initial.map(|value| scale(value, 96)), initial);
        assert_eq!(rescale(125, 120, 144), 150);
        assert_eq!(rescale(-7, 96, 144), -11);
        assert_eq!(PICKER_FONTS[3].height(96), 12);
        assert_eq!(PICKER_FONTS[3].height(144), 19);
        assert_eq!(PICKER_FONTS[3].height(192), 25);
        assert_eq!(SETTINGS_FONTS[4].family, "Consolas");
    }
}
