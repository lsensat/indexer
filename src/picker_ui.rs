use crate::ui::window_dpi;
use crate::{
    PICKER_CANCEL, PICKER_CHOOSE, PICKER_DEACTIVATED, PICKER_FILTER, PICKER_MOVED, PICKER_QUERY,
    PICKER_SELECTION, PICKER_SUGGEST,
    config::Theme,
    mail_filter::{Attachments, Field, Filters, MatchMode, Received},
    outlook,
    overlay::{set_text, wide},
};
use std::mem::size_of;
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::SystemServices::{SS_ENDELLIPSIS, SS_OWNERDRAW, SS_RIGHT},
        UI::{
            Controls::{
                DRAWITEMSTRUCT, EM_GETSEL, EM_SETCUEBANNER, EM_SETSEL, HDI_TEXT, HDI_WIDTH,
                HDITEMW, HDM_GETITEMCOUNT, HDM_GETITEMW, LIST_VIEW_ITEM_STATE_FLAGS, LVCF_TEXT,
                LVCF_WIDTH, LVCOLUMNW, LVIF_TEXT, LVIS_FOCUSED, LVIS_SELECTED, LVITEMW,
                LVM_DELETEALLITEMS, LVM_DELETECOLUMN, LVM_ENSUREVISIBLE, LVM_GETCOLUMNWIDTH,
                LVM_GETHEADER, LVM_GETNEXTITEM, LVM_INSERTCOLUMNW, LVM_INSERTITEMW, LVM_SETBKCOLOR,
                LVM_SETCOLUMNWIDTH, LVM_SETEXTENDEDLISTVIEWSTYLE, LVM_SETITEMSTATE,
                LVM_SETITEMTEXTW, LVM_SETTEXTBKCOLOR, LVM_SETTEXTCOLOR, LVN_ITEMCHANGED,
                LVNI_SELECTED, LVS_EX_DOUBLEBUFFER, LVS_EX_FULLROWSELECT, LVS_NOSORTHEADER,
                LVS_REPORT, LVS_SHOWSELALWAYS, LVS_SINGLESEL, NM_DBLCLK, NMHDR, NMITEMACTIVATE,
                NMLISTVIEW, ODS_FOCUS, ODS_SELECTED,
            },
            HiDpi::AdjustWindowRectExForDpi,
            Input::KeyboardAndMouse::{GetFocus, SetFocus},
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::*,
        },
    },
    core::{PCWSTR, PWSTR, Result, w},
};

use crate::email_preview::EmailPreview;
use crate::ui::{
    CAPTION_EX, EDIT_FRAME_FIRST, HELP, Layout, PICKER_FONTS, STATUS, TextStyle, WindowLayout,
    draw_button_symbol, draw_edit_frame, high_contrast, palette, post_owner, read_text,
    register_window, rescale, rgb, scale, set_caption_theme, set_edit_margins, surface_brush,
    theme, window_message,
};
const CLASS: PCWSTR = w!("Keyhint.Picker.081e7718");
pub(crate) unsafe fn register(instance: HINSTANCE, icon: HICON) -> Result<()> {
    register_window(instance, icon, CLASS, Some(procedure))
}
const QUERY: usize = 40;
const RESULTS: usize = 41;
const INDEX_STATUS: usize = 45;
const SCOPE_HINT: usize = 81;
const MAIL_FILTER: usize = 82;
const FILTER_SUGGESTION: usize = 85;
pub(crate) const PICKER_QUERY_LIMIT: usize = 160;
const RESULTS_HEADER_STYLE: usize = 1;
unsafe fn set_results_colors(list: HWND) {
    let palette = palette();
    for (message, color) in [
        (LVM_SETBKCOLOR, palette.field),
        (LVM_SETTEXTBKCOLOR, palette.field),
        (LVM_SETTEXTCOLOR, palette.text),
    ] {
        SendMessageW(list, message, None, Some(LPARAM(color.0 as isize)));
    }
}

unsafe fn draw_filter_button(item: &DRAWITEMSTRUCT) {
    let palette = palette();
    let pressed = item.itemState.0 & ODS_SELECTED.0 != 0;
    let active = GetWindowLongPtrW(item.hwndItem, GWLP_USERDATA) != 0;
    let background = if pressed {
        palette.selected
    } else {
        palette.field
    };
    let fill = CreateSolidBrush(background);
    FillRect(item.hDC, &item.rcItem, fill);
    let _ = DeleteObject(fill.into());
    let foreground = match (theme(), active) {
        (Theme::Light, false) => rgb(116, 121, 127),
        (Theme::Light, true) => rgb(76, 82, 89),
        (Theme::Dark, false) => rgb(157, 162, 168),
        (Theme::Dark, true) => rgb(213, 216, 219),
    };
    let mask = include_bytes!("../assets/filter-alpha.bin");
    draw_button_symbol(item, item.rcItem, foreground, background, mask);
    if item.itemState.0 & ODS_FOCUS.0 != 0 {
        let mut focus = item.rcItem;
        let _ = InflateRect(&mut focus, -2, -2);
        let _ = DrawFocusRect(item.hDC, &focus);
    }
}

unsafe fn draw_filter_suggestions(item: &DRAWITEMSTRUCT) {
    let labels = read_text(item.hwndItem);
    let Ok(selected) = usize::try_from(GetWindowLongPtrW(item.hwndItem, GWLP_USERDATA)) else {
        return;
    };
    let palette = palette();
    let fill = CreateSolidBrush(palette.background);
    FillRect(item.hDC, &item.rcItem, fill);
    let _ = DeleteObject(fill.into());
    let saved = SaveDC(item.hDC);
    let font = SendMessageW(item.hwndItem, WM_GETFONT, None, None);
    if font.0 != 0 {
        SelectObject(item.hDC, HGDIOBJ(font.0 as *mut _));
    }
    SetBkMode(item.hDC, TRANSPARENT);

    let dpi = window_dpi(item.hwndItem);
    let gap = scale(3, dpi);
    let mut left = item.rcItem.left;
    let text_style = DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX;
    let mut entries: Vec<_> = labels
        .lines()
        .map(|label| {
            let mut text = wide(label);
            text.pop();
            let mut bounds = RECT::default();
            DrawTextW(item.hDC, &mut text, &mut bounds, text_style | DT_CALCRECT);
            let width = bounds.right - bounds.left + 2 * gap;
            let start = left;
            left += width;
            (text, start, width)
        })
        .collect();
    if let Some((_, start, width)) = entries.get(selected) {
        let hint_width = scale(24, dpi);
        let right = item.rcItem.right - hint_width;
        let overflow = scale(12, dpi);
        let offset = if left > right {
            (*start + *width - (right - overflow)).max(0)
        } else {
            0
        };
        let clipped_left = item.rcItem.left + if offset > 0 { overflow } else { 0 };
        let clipped_right = right - if left - offset > right { overflow } else { 0 };

        let content = SaveDC(item.hDC);
        IntersectClipRect(
            item.hDC,
            clipped_left,
            item.rcItem.top,
            clipped_right,
            item.rcItem.bottom,
        );
        SetTextColor(item.hDC, palette.muted);
        for (index, (text, start, width)) in entries.iter_mut().enumerate() {
            let mut bounds = RECT {
                left: *start - offset,
                right: *start - offset + *width,
                ..item.rcItem
            };
            if bounds.left < clipped_left || bounds.right > clipped_right {
                continue;
            }
            if index == selected {
                let fill = CreateSolidBrush(palette.selected);
                FillRect(item.hDC, &bounds, fill);
                let _ = DeleteObject(fill.into());
                SetTextColor(item.hDC, palette.text);
            }
            bounds.left += gap;
            DrawTextW(item.hDC, text, &mut bounds, text_style);
            SetTextColor(item.hDC, palette.muted);
        }
        let _ = RestoreDC(item.hDC, content);
        SetTextColor(item.hDC, palette.muted);
        let mut hint = RECT {
            left: right,
            ..item.rcItem
        };
        let mut tab: Vec<_> = "Tab".encode_utf16().collect();
        DrawTextW(item.hDC, &mut tab, &mut hint, text_style | DT_RIGHT);
        if offset > 0 {
            let mut edge = RECT {
                right: clipped_left,
                ..item.rcItem
            };
            DrawTextW(
                item.hDC,
                &mut ['‹' as u16],
                &mut edge,
                text_style | DT_CENTER,
            );
        }
        if clipped_right < right {
            let mut edge = RECT {
                left: clipped_right,
                right,
                ..item.rcItem
            };
            DrawTextW(
                item.hDC,
                &mut ['›' as u16],
                &mut edge,
                text_style | DT_CENTER,
            );
        }
    }

    let _ = RestoreDC(item.hDC, saved);
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PickerColumns {
    Files,
    Apps,
    Mail,
    Messages,
    Web,
}

impl PickerColumns {
    fn headers(self) -> &'static [(&'static str, i32)] {
        match self {
            Self::Mail => &[
                ("Subject", 39),
                ("Sender", 21),
                ("Received", 22),
                ("Account", 18),
            ],
            Self::Messages => &[
                ("Message", 39),
                ("Sender", 18),
                ("Sent", 22),
                ("Conversation", 21),
            ],
            Self::Apps => &[("Name", 43), ("Type", 14), ("Location", 43)],
            Self::Files => &[("Name", 50), ("Type", 8), ("Modified", 21), ("Created", 21)],
            Self::Web => &[("Search query", 76), ("Open in", 24)],
        }
    }
}

pub struct MailFilterMenu {
    window: HWND,
    filter: HWND,
    query: HWND,
}

pub struct PickerPanel {
    pub window: HWND,
    query: HWND,
    suggestion: HWND,
    filter: HWND,
    list: HWND,
    preview: EmailPreview,
    status: HWND,
    index_status: HWND,
    scope_hint: Option<HWND>,
    status_width: i32,
    index_width: i32,
    scope_width: i32,
    count: usize,
    result_width: i32,
    results_rect: [i32; 4],
    columns: PickerColumns,
    scopes_visible: bool,
}

unsafe extern "system" fn query_behavior(
    query: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    id: usize,
    _data: usize,
) -> LRESULT {
    if msg == WM_NCDESTROY {
        let _ = RemoveWindowSubclass(query, Some(query_behavior), id);
    }
    let result = DefSubclassProc(query, msg, w, l);
    if matches!(msg, WM_KEYUP | WM_LBUTTONUP | WM_SETFOCUS | WM_KILLFOCUS)
        && let Ok(picker) = GetParent(query)
    {
        post_owner(picker, PICKER_SUGGEST, 0);
    }
    result
}

unsafe extern "system" fn results_header_style(
    header: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    id: usize,
    _data: usize,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND if !high_contrast() => return LRESULT(1),
        WM_PAINT if !high_contrast() => {
            let mut paint = PAINTSTRUCT::default();
            let dc = BeginPaint(header, &mut paint);
            paint_results_header(header, dc);
            let _ = EndPaint(header, &paint);
            return LRESULT(0);
        }
        WM_PRINTCLIENT if !high_contrast() => {
            paint_results_header(header, HDC(w.0 as *mut _));
            return LRESULT(0);
        }
        WM_NCDESTROY => {
            let _ = RemoveWindowSubclass(header, Some(results_header_style), id);
        }
        _ => {}
    }
    DefSubclassProc(header, msg, w, l)
}

unsafe fn paint_results_header(header: HWND, dc: HDC) {
    let mut client = RECT::default();
    if dc.is_invalid() || GetClientRect(header, &mut client).is_err() {
        return;
    }
    let state = SaveDC(dc);
    if state == 0 {
        return;
    }
    let palette = palette();
    FillRect(dc, &client, surface_brush(false));
    let border = HBRUSH(GetStockObject(DC_BRUSH).0);
    SetDCBrushColor(dc, palette.border);
    FillRect(
        dc,
        &RECT {
            top: client.bottom - 1,
            ..client
        },
        border,
    );
    let font = SendMessageW(header, WM_GETFONT, None, None);
    if font.0 != 0 {
        SelectObject(dc, HGDIOBJ(font.0 as *mut _));
    }
    SetBkMode(dc, TRANSPARENT);
    SetTextColor(dc, palette.text);

    let padding = scale(8, window_dpi(header));
    let count = SendMessageW(header, HDM_GETITEMCOUNT, None, None).0;
    let mut left = 0;
    for index in 0..count {
        let mut text = [0; 128];
        let mut item = HDITEMW {
            mask: HDI_TEXT | HDI_WIDTH,
            pszText: PWSTR(text.as_mut_ptr()),
            cchTextMax: text.len() as i32,
            ..Default::default()
        };
        if SendMessageW(
            header,
            HDM_GETITEMW,
            Some(WPARAM(index as usize)),
            Some(LPARAM((&mut item as *mut HDITEMW) as isize)),
        )
        .0 == 0
        {
            break;
        }
        let right = left + item.cxy;
        if item.cxy > 0 {
            FillRect(
                dc,
                &RECT {
                    left: right - 1,
                    right,
                    ..client
                },
                border,
            );
        }
        if item.cxy > 2 * padding {
            let len = text
                .iter()
                .position(|&unit| unit == 0)
                .unwrap_or(text.len());
            let mut label = RECT {
                left: left + padding,
                right: right - padding,
                ..client
            };
            DrawTextW(
                dc,
                &mut text[..len],
                &mut label,
                DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
        }
        left = right;
    }
    let _ = RestoreDC(dc, state);
}

impl PickerPanel {
    pub unsafe fn open(
        instance: HINSTANCE,
        owner: HWND,
        anchor: HWND,
        title: &str,
        placeholder: &str,
        scopes: Option<&str>,
    ) -> Result<Self> {
        let mut monitor = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let _ = GetMonitorInfoW(
            MonitorFromWindow(anchor, MONITOR_DEFAULTTOPRIMARY),
            &mut monitor,
        );
        let area = monitor.rcWork;
        let style = WS_CAPTION | WS_SYSMENU | WS_POPUP;
        let ex = CAPTION_EX;
        let window = CreateWindowExW(
            ex,
            CLASS,
            PCWSTR(wide(title).as_ptr()),
            style,
            area.left,
            area.top,
            550,
            370,
            Some(owner),
            None,
            Some(instance),
            None,
        )?;
        set_caption_theme(window);
        let dpi = window_dpi(window);
        let scale = |n| (n * dpi as i32 + 48) / 96;
        let result = (|| {
            let work_w = area.right - area.left;
            let work_h = area.bottom - area.top;
            let width = ((work_w - scale(32)) * 96 / dpi as i32).clamp(300, 680);
            let height = ((work_h - scale(42)) * 96 / dpi as i32).clamp(220, 400);
            let mut frame = RECT {
                left: 0,
                top: 0,
                right: scale(width),
                bottom: scale(height),
            };
            AdjustWindowRectExForDpi(&mut frame, style, false, ex, dpi)?;
            let w = frame.right - frame.left;
            let h = frame.bottom - frame.top;
            SetWindowPos(
                window,
                None,
                area.left + ((work_w - w) / 2).max(0),
                area.top + ((work_h - h) / 4).max(0),
                w,
                h,
                SWP_NOZORDER | SWP_NOACTIVATE,
            )?;
            let window_layout =
                WindowLayout::install(window, dpi, PICKER_FONTS, Some(reflow_picker))?;
            let layout = Layout {
                window,
                instance,
                dpi,
                layout: &window_layout,
                page: None,
            };
            let query_top = if scopes.is_some() {
                16
            } else {
                layout.label(0, title, [22, 14, width - 44, 32], 1)?;
                53
            };
            let query = layout.edit(
                QUERY,
                "",
                [22, query_top, width - 44, 32],
                PICKER_QUERY_LIMIT,
            )?;
            let _ = SetWindowSubclass(query, Some(query_behavior), 1, 0);
            let filter = layout.button(
                MAIL_FILTER,
                "Email filters",
                [width - 56, query_top + 1, 33, 30],
            )?;
            let _ = SetWindowPos(
                filter,
                Some(HWND_TOP),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
            let _ = ShowWindow(filter, SW_HIDE);
            let cue = wide(placeholder);
            SendMessageW(
                query,
                EM_SETCUEBANNER,
                Some(WPARAM(1)),
                Some(LPARAM(cue.as_ptr() as isize)),
            );
            let results_rect = [22, query_top + 43, width - 44, height - query_top - 87];
            let suggestion = layout.child(
                w!("STATIC"),
                FILTER_SUGGESTION,
                "",
                [23, query_top + 37, width - 46, 18],
                WS_EX_LEFT,
                WINDOW_STYLE(SS_OWNERDRAW.0),
                3,
            )?;
            let _ = ShowWindow(suggestion, SW_HIDE);
            let list = layout.child(
                w!("SysListView32"),
                RESULTS,
                "",
                results_rect,
                WS_EX_LEFT,
                WS_BORDER
                    | WS_TABSTOP
                    | WINDOW_STYLE(
                        LVS_REPORT | LVS_SINGLESEL | LVS_SHOWSELALWAYS | LVS_NOSORTHEADER,
                    ),
                0,
            )?;
            SendMessageW(
                list,
                LVM_SETEXTENDEDLISTVIEWSTYLE,
                None,
                Some(LPARAM(
                    (LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER) as isize,
                )),
            );
            set_results_colors(list);
            let preview = EmailPreview::open(window, instance)?;
            let status = layout.label(STATUS, "", [22, height - 35, width - 44, 22], 3)?;
            let index_width = (width / 3).min(188);
            let index_status = layout.child(
                w!("STATIC"),
                INDEX_STATUS,
                "",
                [width - 22 - index_width, height - 35, index_width, 22],
                WS_EX_LEFT,
                WINDOW_STYLE(SS_RIGHT.0 | SS_ENDELLIPSIS.0),
                3,
            )?;
            let _ = ShowWindow(index_status, SW_HIDE);
            let scope_width = (width - 86).min(284);
            let scope_hint = scopes
                .map(|text| {
                    layout.child(
                        w!("STATIC"),
                        SCOPE_HINT,
                        text,
                        [width - 22 - scope_width, height - 35, scope_width, 22],
                        WS_EX_LEFT,
                        WINDOW_STYLE(SS_RIGHT.0 | SS_ENDELLIPSIS.0),
                        3,
                    )
                })
                .transpose()?;
            let panel = Self {
                window,
                query,
                suggestion,
                filter,
                list,
                preview,
                status,
                index_status,
                scope_hint,
                status_width: width - 44,
                index_width: index_width + 10,
                scope_width: scope_width + 10,
                count: 0,
                result_width: width - 65,
                results_rect,
                columns: if scopes.is_some() {
                    PickerColumns::Files
                } else {
                    PickerColumns::Apps
                },
                scopes_visible: false,
            };
            panel.add_columns();
            let header = HWND(SendMessageW(list, LVM_GETHEADER, None, None).0 as *mut _);
            if !header.is_invalid() {
                let _ =
                    SetWindowSubclass(header, Some(results_header_style), RESULTS_HEADER_STYLE, 0);
            }
            Ok(panel)
        })();
        if let Ok(panel) = &result {
            let _ = ShowWindow(window, SW_SHOW);
            let _ = SetForegroundWindow(window);
            let _ = SetFocus(Some(panel.query));
        } else {
            let _ = DestroyWindow(window);
        }
        result
    }

    pub unsafe fn query(&self) -> String {
        read_text(self.query).trim().to_owned()
    }

    pub unsafe fn query_caret_at_end(&self) -> bool {
        if GetFocus() != self.query {
            return false;
        }
        let (mut start, mut end) = (0u32, 0u32);
        SendMessageW(
            self.query,
            EM_GETSEL,
            Some(WPARAM((&mut start as *mut u32) as usize)),
            Some(LPARAM((&mut end as *mut u32) as isize)),
        );
        start == end && end == GetWindowTextLengthW(self.query) as u32
    }

    pub unsafe fn show_suggestions(&self, options: &[(&str, String)], selected: usize) {
        let visible = !options.is_empty();
        let labels: Vec<_> = options.iter().map(|(label, _)| *label).collect();
        set_text(self.suggestion, &labels.join("\n"));
        self.select_suggestion(selected);
        if IsWindowVisible(self.suggestion).as_bool() != visible {
            let dpi = window_dpi(self.window);
            let [x, y, width, height] = results_bounds(self.results_rect, visible, dpi);
            let _ = SetWindowPos(
                self.list,
                None,
                x,
                y,
                width,
                height,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            let _ = ShowWindow(self.suggestion, if visible { SW_SHOWNA } else { SW_HIDE });
        }
    }

    pub unsafe fn select_suggestion(&self, selected: usize) {
        SetWindowLongPtrW(self.suggestion, GWLP_USERDATA, selected as isize);
        let _ = InvalidateRect(Some(self.suggestion), None, false);
    }

    pub fn preview_window(&self) -> HWND {
        self.preview.window
    }
    pub unsafe fn show_preview(&self, visible: bool) {
        self.preview.show(visible, self.query);
    }
    pub unsafe fn position_preview(&self) -> Result<()> {
        self.preview.position_preview()
    }
    pub unsafe fn set_preview_text(&self, text: &str) {
        self.preview.set_preview_text(text);
    }
    pub unsafe fn set_mail_preview(&self, preview: &outlook::Preview) {
        self.preview.set_mail_preview(preview);
    }
    pub unsafe fn scroll_preview(&self, down: bool) {
        self.preview.scroll_preview(down);
    }
    pub unsafe fn scroll_preview_wheel(&self, delta: i32) {
        self.preview.scroll_preview_wheel(delta);
    }
    pub unsafe fn refresh_theme(&self) {
        crate::ui::refresh_theme(self.window);
        set_results_colors(self.list);
    }

    pub unsafe fn show_mail_filters(&self, filters: Option<(Filters, MatchMode)>) {
        let visible = filters.is_some();
        SetWindowLongPtrW(
            self.filter,
            GWLP_USERDATA,
            isize::from(filters.is_some_and(|(filters, mode)| {
                filters != Filters::default() || mode != MatchMode::default()
            })),
        );
        set_edit_margins(
            self.query,
            window_dpi(self.window),
            if visible { 39 } else { 9 },
        );
        let _ = ShowWindow(self.filter, if visible { SW_SHOWNA } else { SW_HIDE });
        if visible {
            let _ = InvalidateRect(Some(self.filter), None, false);
        }
    }

    pub unsafe fn filter_has_focus(&self) -> bool {
        GetFocus() == self.filter
    }

    pub unsafe fn set_query(&self, query: &str) {
        set_text(self.query, query);
        let _ = SetFocus(Some(self.query));
        let end = query.encode_utf16().count();
        SendMessageW(
            self.query,
            EM_SETSEL,
            Some(WPARAM(end)),
            Some(LPARAM(end as isize)),
        );
    }

    pub fn mail_filter_menu(&self) -> MailFilterMenu {
        MailFilterMenu {
            window: self.window,
            filter: self.filter,
            query: self.query,
        }
    }
}

impl MailFilterMenu {
    pub unsafe fn choose(
        &self,
        mut filters: Filters,
        mut mode: MatchMode,
    ) -> Option<(Filters, MatchMode)> {
        if !IsWindowVisible(self.filter).as_bool() {
            return None;
        }
        let menu = CreatePopupMenu().ok()?;
        for (id, label, checked) in [
            (13, "All words", mode == MatchMode::AllWords),
            (14, "Exact phrase", mode == MatchMode::ExactPhrase),
            (0, "", false),
            (
                1,
                "Subject, sender or body",
                filters.field == Field::Anywhere,
            ),
            (2, "Subject only", filters.field == Field::Subject),
            (3, "Sender only", filters.field == Field::Sender),
            (4, "Body only", filters.field == Field::Body),
            (0, "", false),
            (5, "Any time", filters.received == Received::Anytime),
            (6, "Today", filters.received == Received::Today),
            (7, "Last 7 days", filters.received == Received::LastWeek),
            (8, "Last 30 days", filters.received == Received::LastMonth),
            (0, "", false),
            (
                9,
                "Any attachment status",
                filters.attachments == Attachments::Either,
            ),
            (
                10,
                "With attachments",
                filters.attachments == Attachments::With,
            ),
            (
                11,
                "Without attachments",
                filters.attachments == Attachments::Without,
            ),
            (0, "", false),
            (12, "Clear filters", false),
        ] {
            let flags = if id == 0 {
                MF_SEPARATOR
            } else if checked {
                MF_STRING | MF_CHECKED
            } else {
                MF_STRING
            };
            let label = wide(label);
            let _ = AppendMenuW(menu, flags, id, PCWSTR(label.as_ptr()));
        }
        let mut anchor = RECT::default();
        let choice = if GetWindowRect(self.filter, &mut anchor).is_ok() {
            TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTALIGN,
                anchor.right,
                anchor.bottom,
                None,
                self.window,
                None,
            )
            .0
        } else {
            0
        };
        let _ = DestroyMenu(menu);
        if choice != 0 && IsWindow(Some(self.query)).as_bool() {
            let _ = SetFocus(Some(self.query));
        }
        match choice {
            1 => filters.field = Field::Anywhere,
            2 => filters.field = Field::Subject,
            3 => filters.field = Field::Sender,
            4 => filters.field = Field::Body,
            5 => filters.received = Received::Anytime,
            6 => filters.received = Received::Today,
            7 => filters.received = Received::LastWeek,
            8 => filters.received = Received::LastMonth,
            9 => filters.attachments = Attachments::Either,
            10 => filters.attachments = Attachments::With,
            11 => filters.attachments = Attachments::Without,
            12 => {
                filters = Filters::default();
                mode = MatchMode::default();
            }
            13 => mode = MatchMode::AllWords,
            14 => mode = MatchMode::ExactPhrase,
            _ => return None,
        }
        Some((filters, mode))
    }
}

impl PickerPanel {
    pub unsafe fn type_units(&self, units: &[u16]) {
        for &unit in units {
            SendMessageW(
                self.query,
                WM_CHAR,
                Some(WPARAM(unit as usize)),
                Some(LPARAM(1)),
            );
        }
    }

    pub unsafe fn replay_edit_command(&self, key: u8) {
        match key {
            b'A' => {
                SendMessageW(self.query, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
            }
            b'V' => {
                SendMessageW(self.query, WM_PASTE, None, None);
            }
            b'X' => {
                SendMessageW(self.query, WM_CUT, None, None);
            }
            b'C' => {
                SendMessageW(self.query, WM_COPY, None, None);
            }
            b'Z' => {
                SendMessageW(self.query, WM_UNDO, None, None);
            }
            _ => {}
        }
    }

    unsafe fn add_columns(&self) {
        for (index, &(label, percent)) in self.columns.headers().iter().enumerate() {
            let mut label = wide(label);
            let column = LVCOLUMNW {
                mask: LVCF_TEXT | LVCF_WIDTH,
                cx: scale(self.result_width, window_dpi(self.window)) * percent / 100,
                pszText: PWSTR(label.as_mut_ptr()),
                ..Default::default()
            };
            SendMessageW(
                self.list,
                LVM_INSERTCOLUMNW,
                Some(WPARAM(index)),
                Some(LPARAM((&column as *const LVCOLUMNW) as isize)),
            );
        }
    }

    pub unsafe fn set_results(
        &mut self,
        rows: &[[String; 4]],
        columns: PickerColumns,
        show_scopes: bool,
        status: &str,
        selected: usize,
    ) {
        SendMessageW(self.list, WM_SETREDRAW, Some(WPARAM(0)), None);
        SendMessageW(self.list, LVM_DELETEALLITEMS, None, None);
        let mail = columns == PickerColumns::Mail;
        let footer_changed =
            (self.columns == PickerColumns::Mail) != mail || self.scopes_visible != show_scopes;
        if self.columns != columns {
            for _ in self.columns.headers() {
                SendMessageW(self.list, LVM_DELETECOLUMN, Some(WPARAM(0)), None);
            }
            self.columns = columns;
            self.add_columns();
        }
        if footer_changed {
            self.scopes_visible = show_scopes;
            let status_width = if mail {
                self.status_width - self.index_width
            } else if show_scopes {
                self.status_width - self.scope_width
            } else {
                self.status_width
            };
            let _ = SetWindowPos(
                self.status,
                None,
                0,
                0,
                scale(status_width, window_dpi(self.window)),
                scale(22, window_dpi(self.window)),
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
            let _ = ShowWindow(self.index_status, if mail { SW_SHOWNA } else { SW_HIDE });
            if let Some(hint) = self.scope_hint {
                let _ = ShowWindow(hint, if show_scopes { SW_SHOWNA } else { SW_HIDE });
            }
        }
        self.count = 0;
        for row in rows {
            let mut name = wide(&row[0]);
            let item = LVITEMW {
                mask: LVIF_TEXT,
                iItem: self.count as i32,
                pszText: PWSTR(name.as_mut_ptr()),
                ..Default::default()
            };
            if SendMessageW(
                self.list,
                LVM_INSERTITEMW,
                None,
                Some(LPARAM((&item as *const LVITEMW) as isize)),
            )
            .0 < 0
            {
                break;
            }
            for (index, label) in row.iter().enumerate().take(columns.headers().len()).skip(1) {
                let mut label = wide(label);
                let item = LVITEMW {
                    iSubItem: index as i32,
                    pszText: PWSTR(label.as_mut_ptr()),
                    ..Default::default()
                };
                SendMessageW(
                    self.list,
                    LVM_SETITEMTEXTW,
                    Some(WPARAM(self.count)),
                    Some(LPARAM((&item as *const LVITEMW) as isize)),
                );
            }
            self.count += 1;
        }
        if self.count > 0 {
            self.select(selected);
        }
        SendMessageW(self.list, WM_SETREDRAW, Some(WPARAM(1)), None);
        let _ = InvalidateRect(Some(self.list), None, true);
        self.set_status(status);
    }

    pub unsafe fn set_status(&self, status: &str) {
        set_text(self.status, status);
    }

    pub unsafe fn set_index_status(&self, status: &str) {
        set_text(self.index_status, status);
    }

    pub unsafe fn selected(&self) -> Option<usize> {
        usize::try_from(
            SendMessageW(
                self.list,
                LVM_GETNEXTITEM,
                Some(WPARAM(usize::MAX)),
                Some(LPARAM(LVNI_SELECTED as isize)),
            )
            .0,
        )
        .ok()
        .filter(|&index| index < self.count)
    }

    pub unsafe fn select(&self, index: usize) {
        if index < self.count {
            let state = LIST_VIEW_ITEM_STATE_FLAGS(LVIS_SELECTED.0 | LVIS_FOCUSED.0);
            let item = LVITEMW {
                state,
                stateMask: state,
                ..Default::default()
            };
            SendMessageW(
                self.list,
                LVM_SETITEMSTATE,
                Some(WPARAM(index)),
                Some(LPARAM((&item as *const LVITEMW) as isize)),
            );
            SendMessageW(self.list, LVM_ENSUREVISIBLE, Some(WPARAM(index)), None);
        }
    }

    pub unsafe fn move_selection(&self, down: bool) {
        if self.count == 0 {
            return;
        }
        let index = self.selected().unwrap_or(0);
        let next = if down {
            (index + 1).min(self.count - 1)
        } else {
            index.saturating_sub(1)
        };
        self.select(next);
    }
}

impl Drop for PickerPanel {
    fn drop(&mut self) {
        unsafe {
            if IsWindow(Some(self.window)).as_bool() {
                let _ = DestroyWindow(self.window);
            }
        }
    }
}

const SUGGESTION_SPACE: i32 = 15;

fn results_bounds([x, y, width, height]: [i32; 4], suggestion: bool, dpi: u32) -> [i32; 4] {
    let space = if suggestion {
        scale(SUGGESTION_SPACE, dpi)
    } else {
        0
    };
    [
        scale(x, dpi),
        scale(y, dpi) + space,
        scale(width, dpi),
        scale(height, dpi) - space,
    ]
}

unsafe fn reflow_picker(window: HWND, layout: &WindowLayout, old_dpi: u32, dpi: u32) {
    let control = |id| GetDlgItem(Some(window), id as i32).ok();
    let visible = |id| control(id).filter(|&hwnd| IsWindowVisible(hwnd).as_bool());
    if let Some(query) = control(QUERY) {
        set_edit_margins(
            query,
            dpi,
            if visible(MAIL_FILTER).is_some() {
                39
            } else {
                9
            },
        );
    }
    if let Some(list) = control(RESULTS) {
        if let Some(rect) = layout.rect(list) {
            let [x, y, width, height] =
                results_bounds(rect, visible(FILTER_SUGGESTION).is_some(), dpi);
            let _ = SetWindowPos(
                list,
                None,
                x,
                y,
                width,
                height,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        let header = HWND(SendMessageW(list, LVM_GETHEADER, None, None).0 as *mut _);
        if !header.is_invalid() {
            let columns = SendMessageW(header, HDM_GETITEMCOUNT, None, None).0;
            for index in 0..columns.max(0) as usize {
                let width =
                    SendMessageW(list, LVM_GETCOLUMNWIDTH, Some(WPARAM(index)), None).0 as i32;
                SendMessageW(
                    list,
                    LVM_SETCOLUMNWIDTH,
                    Some(WPARAM(index)),
                    Some(LPARAM(rescale(width, old_dpi, dpi) as isize)),
                );
            }
            let font = SendMessageW(list, WM_GETFONT, None, None);
            SendMessageW(
                header,
                WM_SETFONT,
                Some(WPARAM(font.0 as usize)),
                Some(LPARAM(1)),
            );
        }
    }
    if let Some(status) = control(STATUS)
        && let Some([_, _, width, height]) = layout.rect(status)
    {
        let reserved = visible(INDEX_STATUS)
            .or_else(|| visible(SCOPE_HINT))
            .and_then(|label| layout.rect(label))
            .map_or(0, |[_, _, width, _]| width + 10);
        let _ = SetWindowPos(
            status,
            None,
            0,
            0,
            scale(width - reserved, dpi),
            scale(height, dpi),
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
    post_owner(window, PICKER_MOVED, 0);
}
unsafe extern "system" fn procedure(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_MOVE => {
            post_owner(hwnd, PICKER_MOVED, 0);
            DefWindowProcW(hwnd, msg, w, l)
        }
        WM_ACTIVATE if w.0 as u16 == WA_INACTIVE as u16 => {
            post_owner(hwnd, PICKER_DEACTIVATED, 0);
            DefWindowProcW(hwnd, msg, w, l)
        }
        WM_COMMAND => {
            let id = w.0 & 0xffff;
            let event = (w.0 >> 16) as u32;
            match id {
                QUERY if event == EN_CHANGE => post_owner(hwnd, PICKER_QUERY, 0),
                MAIL_FILTER => post_owner(hwnd, PICKER_FILTER, 0),
                id if id >= EDIT_FRAME_FIRST => {
                    if let Ok(edit) = GetDlgItem(Some(hwnd), (id - EDIT_FRAME_FIRST) as i32) {
                        let _ = SetFocus(Some(edit));
                    }
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_NOTIFY if l.0 != 0 => {
            let notification = &*(l.0 as *const NMHDR);
            if notification.idFrom == RESULTS {
                if notification.code == NM_DBLCLK && (*(l.0 as *const NMITEMACTIVATE)).iItem >= 0 {
                    post_owner(hwnd, PICKER_CHOOSE, 0);
                } else if notification.code == LVN_ITEMCHANGED {
                    let change = &*(l.0 as *const NMLISTVIEW);
                    if change.iItem >= 0
                        && change.uNewState & LVIS_SELECTED.0 != 0
                        && change.uOldState & LVIS_SELECTED.0 == 0
                    {
                        post_owner(hwnd, PICKER_SELECTION, 0);
                    }
                }
            }
            DefWindowProcW(hwnd, msg, w, l)
        }
        WM_CLOSE => {
            post_owner(hwnd, PICKER_CANCEL, 0);
            LRESULT(0)
        }
        WM_DRAWITEM if l.0 != 0 => {
            let item = &*(l.0 as *const DRAWITEMSTRUCT);
            let id = item.CtlID as usize;
            if id == MAIL_FILTER {
                draw_filter_button(item);
            } else if id == FILTER_SUGGESTION {
                draw_filter_suggestions(item);
            } else if id >= EDIT_FRAME_FIRST {
                draw_edit_frame(item);
            }
            LRESULT(1)
        }
        WM_CTLCOLORSTATIC => {
            let text = match GetDlgCtrlID(HWND(l.0 as *mut _)) as usize {
                STATUS => TextStyle::Status,
                HELP | INDEX_STATUS | SCOPE_HINT => TextStyle::Muted,
                _ => TextStyle::Normal,
            };
            window_message(hwnd, msg, w, l, text, false)
        }
        _ => window_message(hwnd, msg, w, l, TextStyle::Normal, false),
    }
}
