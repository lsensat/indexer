use crate::{
    config::{Appearance, Theme},
    scan::intersect,
};
use std::{ffi::c_void, mem::size_of};
use windows::{
    Win32::{
        Foundation::{COLORREF, HWND, POINT, RECT, SIZE},
        Graphics::Gdi::*,
        UI::WindowsAndMessaging::*,
    },
    core::{PCWSTR, Result, w},
};

#[derive(PartialEq)]
pub struct Hint {
    pub label: String,
    pub index: usize,
    pub target: RECT,
}

pub use crate::hint_labels::labels;

pub fn place_hints(targets: &[RECT], alphabet: &str) -> Vec<Hint> {
    labels(alphabet, targets.len())
        .into_iter()
        .zip(targets.iter().copied())
        .enumerate()
        .map(|(index, (label, target))| Hint {
            label,
            index,
            target,
        })
        .collect()
}

fn local(panel: RECT, origin: RECT) -> RECT {
    rect(
        panel.left - origin.left,
        panel.top - origin.top,
        panel.right - origin.left,
        panel.bottom - origin.top,
    )
}

pub struct Grid {
    levels: Vec<RECT>,
    pub point: POINT,
    pub tiles: Vec<(String, RECT)>,
}

impl Grid {
    pub fn new(bounds: RECT, alphabet: &str, dpi: u32) -> Self {
        let mut grid = Self {
            levels: vec![bounds],
            point: POINT::default(),
            tiles: Vec::new(),
        };
        grid.rebuild(alphabet, dpi);
        grid
    }

    pub fn region(&self) -> RECT {
        *self.levels.last().unwrap()
    }

    pub fn zoom(&mut self, tile: RECT, alphabet: &str, dpi: u32) {
        self.levels.push(tile);
        self.rebuild(alphabet, dpi);
    }

    pub fn back(&mut self, alphabet: &str, dpi: u32) {
        if self.levels.len() > 1 {
            self.levels.pop();
            self.rebuild(alphabet, dpi);
        }
    }

    pub fn nudge(&mut self, dx: i32, dy: i32) {
        let outer = self.levels[0];
        self.point.x = (self.point.x + dx).clamp(outer.left, outer.right - 1);
        self.point.y = (self.point.y + dy).clamp(outer.top, outer.bottom - 1);
    }

    fn rebuild(&mut self, alphabet: &str, dpi: u32) {
        let r = self.region();
        let w = r.right - r.left;
        let h = r.bottom - r.top;
        self.point = POINT {
            x: r.left + w / 2,
            y: r.top + h / 2,
        };
        let cols = (w / (46 * dpi as i32 / 96)).clamp(1, 5);
        let rows = (h / (35 * dpi as i32 / 96)).clamp(1, 5);
        self.tiles.clear();
        if cols * rows <= 1 {
            return;
        }
        for (i, label) in labels(alphabet, (cols * rows) as usize)
            .into_iter()
            .enumerate()
        {
            let x = i as i32 % cols;
            let y = i as i32 / cols;
            self.tiles.push((
                label,
                rect(
                    r.left + w * x / cols,
                    r.top + h * y / rows,
                    r.left + w * (x + 1) / cols,
                    r.top + h * (y + 1) / rows,
                ),
            ));
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub unsafe fn draw(
    window: HWND,
    mut bounds: RECT,
    hints: &[Hint],
    prefix: &str,
    status: &str,
    dpi: u32,
    grid: Option<&Grid>,
    appearance: &Appearance,
) -> Result<()> {
    let compact = hints.is_empty() && grid.is_none() && !status.is_empty();
    if compact {
        let bar = status_bar(
            bounds.right - bounds.left,
            bounds.bottom - bounds.top,
            status,
            dpi,
            false,
        );
        bounds = rect(
            bounds.left + bar.left,
            bounds.top + bar.top,
            bounds.left + bar.right,
            bounds.top + bar.bottom,
        );
    }
    let width = bounds.right - bounds.left;
    let height = bounds.bottom - bounds.top;
    let screen = GetDC(None);
    let memory = CreateCompatibleDC(Some(screen));
    let result = if !screen.is_invalid() && !memory.is_invalid() {
        draw_in_dc(
            window, bounds, width, height, hints, prefix, status, dpi, screen, memory, grid,
            compact, appearance,
        )
    } else {
        Err(windows::core::Error::from_thread())
    };
    if !memory.is_invalid() {
        let _ = DeleteDC(memory);
    }
    if !screen.is_invalid() {
        ReleaseDC(None, screen);
    }
    if result.is_ok() {
        let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
    }
    result
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_in_dc(
    window: HWND,
    bounds: RECT,
    width: i32,
    height: i32,
    hints: &[Hint],
    prefix: &str,
    status: &str,
    dpi: u32,
    screen: HDC,
    memory: HDC,
    grid: Option<&Grid>,
    compact: bool,
    appearance: &Appearance,
) -> Result<()> {
    let area = i64::from(width) * i64::from(height);
    if width <= 0 || height <= 0 || area > 80_000_000 {
        return Err(windows::core::Error::from_hresult(
            windows::Win32::Foundation::E_INVALIDARG,
        ));
    }
    let mut bits: *mut c_void = std::ptr::null_mut();
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let bitmap = CreateDIBSection(Some(memory), &info, DIB_RGB_COLORS, &mut bits, None, 0)?;
    let previous = SelectObject(memory, bitmap.into());
    if bits.is_null() || previous.is_invalid() {
        let _ = DeleteObject(bitmap.into());
        return Err(windows::core::Error::from_thread());
    }
    let canvas = rect(0, 0, width, height);
    let scale = |units| (units * dpi as i32 + 48) / 96;
    let mut cards = Vec::new();
    let bar = if status.is_empty() {
        rect(0, 0, 0, 0)
    } else if compact {
        canvas
    } else {
        status_bar(
            width,
            height,
            status,
            dpi,
            grid.is_some_and(|grid| grid.point.y - bounds.top > height - scale(71)),
        )
    };
    let pixels = std::slice::from_raw_parts_mut(bits.cast::<u32>(), area as usize);
    let hint_color = 0xff00_0000 | appearance.hint_rgb();
    let dim = ((appearance.dim_percent as u32 * 255 + 50) / 100) << 24;
    if let Some(grid) = grid {
        pixels.fill(dim);
        fill(pixels, canvas, local(grid.region(), bounds), 0);
        let tiles = grid.tiles.as_slice();
        for (label, tile) in tiles {
            let r = local(*tile, bounds);
            outline(pixels, canvas, r, hint_color);
            if !label.starts_with(prefix) {
                continue;
            }
            let (w, h) = badge_size(label.len(), appearance.hint_size);
            let (w, h) = (scale(w), scale(h));
            let x = r.left + scale(4);
            let y = r.top + scale(4);
            if let Some(badge) = intersect(canvas, rect(x, y, x + w, y + h)) {
                if intersect(badge, bar).is_none() {
                    cards.push((badge, label));
                } else {
                    let alternate = rect(x, y - h - 2, x + w, y - 2);
                    if intersect(alternate, r) == Some(alternate) {
                        cards.push((alternate, label));
                    }
                }
            }
        }
        let x = grid.point.x - bounds.left;
        let y = grid.point.y - bounds.top;
        let length = scale(13);
        fill(
            pixels,
            canvas,
            rect(x - length, y - 1, x + length + 1, y + 2),
            0xff14_201c,
        );
        fill(
            pixels,
            canvas,
            rect(x - 1, y - length, x + 2, y + length + 1),
            0xff14_201c,
        );
        fill(
            pixels,
            canvas,
            rect(x - length, y, x + length + 1, y + 1),
            0xffd1_ffe3,
        );
        fill(
            pixels,
            canvas,
            rect(x, y - length, x + 1, y + length + 1),
            0xffd1_ffe3,
        );
    } else {
        pixels.fill(if hints.is_empty() { 0 } else { dim });
        for hint in hints.iter().filter(|hint| hint.label.starts_with(prefix)) {
            fill(pixels, canvas, local(hint.target, bounds), 0);
        }
        // Compute positions for all hints so filtering does not move the badges.
        let mut occupied = vec![bar];
        let targets: Vec<_> = hints
            .iter()
            .map(|hint| local(hint.target, bounds))
            .collect();
        for hint in hints {
            let r = local(hint.target, bounds);
            let w = scale(9 + ((appearance.hint_size * 9 + 7) / 14) * hint.label.len() as i32)
                .min(width);
            let h = scale(appearance.hint_size + 6).min(height);
            let card = hint_position(canvas, r, w, h, scale(2).max(1), &targets, &occupied);
            occupied.push(card);
            if hint.label.starts_with(prefix) {
                cards.push((card, &hint.label));
            }
        }
    }
    for &(card, _) in &cards {
        fill(pixels, canvas, card, 0xff14_201c);
        let inner = rect(card.left + 1, card.top + 1, card.right - 1, card.bottom - 1);
        fill(pixels, canvas, inner, hint_color);
    }
    let (bar_background, bar_text) = match appearance.theme {
        Theme::Dark => (0xff0f_1420, COLORREF(0x00ff_ffff)),
        Theme::Light => (0xfff2_f2f2, COLORREF(0x0020_140f)),
    };
    fill(pixels, canvas, bar, bar_background);
    SetBkMode(memory, TRANSPARENT);
    let font = mono_font(scale(appearance.hint_size));
    let rgb = appearance.hint_text_rgb();
    SetTextColor(memory, COLORREF(rgb.swap_bytes() >> 8));
    let old_font = (!font.is_invalid()).then(|| SelectObject(memory, font.into()));
    for &(card, label) in &cards {
        write(memory, card, label);
    }
    if let Some(old_font) = old_font {
        SelectObject(memory, old_font);
        let _ = DeleteObject(font.into());
    }
    let font = mono_font(scale(14));
    let old_font = (!font.is_invalid()).then(|| SelectObject(memory, font.into()));
    SetTextColor(memory, bar_text);
    let lines: Vec<_> = status.lines().collect();
    let line_height = if lines.is_empty() {
        0
    } else {
        (bar.bottom - bar.top) / lines.len() as i32
    };
    for (index, line) in lines.iter().enumerate() {
        let top = bar.top + index as i32 * line_height;
        write(
            memory,
            rect(
                bar.left,
                top,
                bar.right,
                (top + line_height).min(bar.bottom),
            ),
            line,
        );
    }
    if let Some(old_font) = old_font {
        SelectObject(memory, old_font);
        let _ = DeleteObject(font.into());
    }
    // GDI text writes RGB. Set alpha after it finishes so the glyphs stay opaque.
    let _ = GdiFlush();
    let pixels = std::slice::from_raw_parts_mut(bits.cast::<u32>(), area as usize);
    for card in cards.into_iter().map(|(card, _)| card).chain([bar]) {
        for y in card.top..card.bottom {
            let start = (y * width + card.left) as usize;
            let end = (y * width + card.right) as usize;
            for pixel in &mut pixels[start..end] {
                *pixel |= 0xff00_0000;
            }
        }
    }
    let result = UpdateLayeredWindow(
        window,
        Some(screen),
        Some(&POINT {
            x: bounds.left,
            y: bounds.top,
        }),
        Some(&SIZE {
            cx: width,
            cy: height,
        }),
        Some(memory),
        Some(&POINT::default()),
        COLORREF(0),
        Some(&BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        }),
        ULW_ALPHA,
    );
    SelectObject(memory, previous);
    let _ = DeleteObject(bitmap.into());
    result
}

fn hint_position(
    canvas: RECT,
    target: RECT,
    width: i32,
    height: i32,
    gap: i32,
    targets: &[RECT],
    occupied: &[RECT],
) -> RECT {
    let positions = [
        (target.right + gap, target.top),
        (target.left - width - gap, target.top),
        (target.left, target.top - height - gap),
        (target.left, target.bottom + gap),
    ];
    for (x, y) in positions {
        let candidate = rect(x, y, x + width, y + height);
        if intersect(canvas, candidate) == Some(candidate)
            && !occupied
                .iter()
                .any(|other| intersect(*other, candidate).is_some())
            && !targets
                .iter()
                .any(|other| intersect(*other, candidate).is_some())
        {
            return candidate;
        }
    }
    // At a screen edge or in a dense grid, use the target's top-left corner.
    let x = target.left.clamp(canvas.left, canvas.right - width);
    let y = target.top.clamp(canvas.top, canvas.bottom - height);
    let fallback = rect(x, y, x + width, y + height);
    if !occupied
        .iter()
        .any(|other| intersect(*other, fallback).is_some())
    {
        return fallback;
    }
    for (x, y) in positions {
        let x = x.clamp(canvas.left, canvas.right - width);
        let y = y.clamp(canvas.top, canvas.bottom - height);
        let candidate = rect(x, y, x + width, y + height);
        if !occupied
            .iter()
            .any(|other| intersect(*other, candidate).is_some())
        {
            return candidate;
        }
    }
    fallback
}

fn badge_size(length: usize, hint_size: i32) -> (i32, i32) {
    (12 + (hint_size * 4 / 7) * length as i32, hint_size + 6)
}

unsafe fn mono_font(height: i32) -> HFONT {
    CreateFontW(
        -height,
        0,
        0,
        0,
        FW_SEMIBOLD.0 as i32,
        0,
        0,
        0,
        DEFAULT_CHARSET,
        OUT_DEFAULT_PRECIS,
        CLIP_DEFAULT_PRECIS,
        ANTIALIASED_QUALITY,
        FIXED_PITCH.0 as u32,
        w!("Consolas"),
    )
}

fn status_bar(width: i32, height: i32, status: &str, dpi: u32, at_top: bool) -> RECT {
    let scale = |units| (units * dpi as i32 + 48) / 96;
    let lines: Vec<_> = status.lines().collect();
    let bar_height = (scale(22) * lines.len().max(1) as i32 + scale(8)).min(height);
    let longest = lines
        .iter()
        .map(|line| line.chars().count())
        .max()
        .unwrap_or(0);
    let bar_width = (scale(8) * longest as i32 + 2 * scale(10)).min(width);
    let left = ((width - bar_width) / 2).max(0);
    let top = if at_top {
        scale(8).min(height - bar_height)
    } else {
        (height - bar_height - scale(12)).max(0)
    };
    rect(left, top, left + bar_width, top + bar_height)
}

fn outline(pixels: &mut [u32], canvas: RECT, r: RECT, color: u32) {
    for edge in [
        rect(r.left, r.top, r.right, r.top + 1),
        rect(r.left, r.bottom - 1, r.right, r.bottom),
        rect(r.left, r.top, r.left + 1, r.bottom),
        rect(r.right - 1, r.top, r.right, r.bottom),
    ] {
        fill(pixels, canvas, edge, color);
    }
}

unsafe fn write(dc: HDC, mut area: RECT, text: &str) {
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    DrawTextW(
        dc,
        &mut wide,
        &mut area,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
    );
}

fn fill(pixels: &mut [u32], canvas: RECT, area: RECT, color: u32) {
    if let Some(area) = intersect(canvas, area) {
        for y in area.top..area.bottom {
            let start = (y * canvas.right + area.left) as usize;
            let end = (y * canvas.right + area.right) as usize;
            pixels[start..end].fill(color);
        }
    }
}

fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
    RECT {
        left,
        top,
        right,
        bottom,
    }
}

pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

pub unsafe fn set_text(window: HWND, text: &str) {
    let _ = SetWindowTextW(window, PCWSTR(wide(text).as_ptr()));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hint_prefers_the_right_edge_without_covering_controls() {
        let canvas = rect(0, 0, 400, 200);
        let target = rect(100, 40, 160, 60);
        assert_eq!(
            hint_position(canvas, target, 20, 18, 2, &[target], &[]),
            rect(162, 40, 182, 58)
        );
        let neighbor = rect(162, 35, 200, 65);
        assert_eq!(
            hint_position(canvas, target, 20, 18, 2, &[target, neighbor], &[]),
            rect(78, 40, 98, 58)
        );
    }

    #[test]
    fn screen_edge_and_crowded_area_keep_badges_visible() {
        let canvas = rect(0, 0, 100, 80);
        let target = rect(80, 0, 100, 20);
        let badge = hint_position(canvas, target, 20, 18, 2, &[target], &[]);
        assert_eq!(badge, rect(58, 0, 78, 18));
        let blocked = rect(58, 0, 78, 18);
        let badge = hint_position(canvas, target, 20, 18, 2, &[target, blocked], &[blocked]);
        assert_eq!(intersect(canvas, badge), Some(badge));
        assert_eq!(intersect(blocked, badge), None);
    }

    #[test]
    fn status_bar_keeps_shortcut_legend_on_its_own_line() {
        let single = status_bar(800, 600, "Hints", 96, false);
        let two = status_bar(800, 600, "Hints\n1 Outlook    2 Link", 96, false);
        assert!(two.bottom - two.top > single.bottom - single.top);
        assert!(two.right - two.left > single.right - single.left);
        assert_eq!(two.bottom, single.bottom);
    }
}
