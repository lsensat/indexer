#![windows_subsystem = "windows"]
#![allow(unsafe_op_in_unsafe_fn)]

use indexer_core::{calculator, hint_labels, matching, sqlite};

mod apps;
mod cloud_folders;
mod config;
mod credentials;
mod email_preview;
mod files;
mod gmail;
mod gmail_auth;
mod http;
mod mail_app;
mod mail_browser;
mod mail_filter;
mod mail_index;
mod messaging;
mod microsoft_mail;
mod outlook;
mod overlay;
mod picker;
mod picker_ui;
mod scan;
mod settings;
mod shortcuts_ui;
mod spark_mail;
mod storage_info;
mod taskbar;
mod ui;
mod ui_replies;

use config::{Config, Hotkey};
use overlay::{Hint, wide};
use scan::{Request, Response};
use std::{
    cell::{Cell, RefCell},
    collections::{HashSet, VecDeque},
    mem::size_of,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc::{Receiver, Sender},
    },
    time::{Duration, Instant},
};
use storage_info::{IndexSource, SyncStatus};
use ui_replies::{WorkerReplies, WorkerReply};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::{
            Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute},
            Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow},
        },
        System::{
            Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
            DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
            LibraryLoader::GetModuleHandleW,
            Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
            Ole::CF_UNICODETEXT,
            SystemServices::{APPCOMMAND_BROWSER_BACKWARD, APPCOMMAND_BROWSER_FORWARD},
        },
        UI::{HiDpi::*, Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*},
    },
    core::{PCWSTR, Result, w},
};

const MAIN_CLASS: PCWSTR = w!("Keyhint.Message.081e7718");
const OVERLAY_CLASS: PCWSTR = w!("Keyhint.Overlay.081e7718");
const TRAY: u32 = WM_APP + 1;
const OPEN_SETTINGS: u32 = WM_APP + 2;
const NAV_KEY: u32 = WM_APP + 3;
const SAVE_SETTINGS: u32 = WM_APP + 4;
const OPEN_SHORTCUTS: u32 = WM_APP + 5;
const SAVE_SHORTCUTS: u32 = WM_APP + 6;
const OPEN_APPS: u32 = WM_APP + 7;
const PICKER_QUERY: u32 = WM_APP + 8;
const PICKER_CHOOSE: u32 = WM_APP + 9;
const PICKER_CANCEL: u32 = WM_APP + 10;
const PICKER_REPLY: u32 = WM_APP + 11;
const PICKER_DEACTIVATED: u32 = WM_APP + 12;
const PICKER_OUTSIDE: u32 = WM_APP + 13;
const SCAN_READY: u32 = WM_APP + 14;
const TASKBAR_READY: u32 = WM_APP + 15;
const PROFILE_IMPORT: u32 = WM_APP + 16;
const PROFILE_EXPORT: u32 = WM_APP + 17;
const OUTLOOK_INBOXES: u32 = WM_APP + 18;
const PICKER_FILTER: u32 = WM_APP + 19;
const PAGE_SCROLL: u32 = WM_APP + 20;
const PICKER_MOVED: u32 = WM_APP + 21;
const PICKER_SELECTION: u32 = WM_APP + 22;
const PICKER_SUGGEST: u32 = WM_APP + 23;
const PICKER_PREVIEW_WHEEL: u32 = WM_APP + 24;
const GMAIL_CONNECT: u32 = WM_APP + 25;
const GMAIL_DISCONNECT: u32 = WM_APP + 26;
const MICROSOFT_CONNECT: u32 = WM_APP + 27;
const MICROSOFT_DISCONNECT: u32 = WM_APP + 28;
const FILE_INDEX_INFO: u32 = WM_APP + 29;
const SYNC_INDEX_SOURCE: u32 = WM_APP + 30;
const MESSAGING_CONNECT: u32 = WM_APP + 31;
const MESSAGING_SYNC: u32 = WM_APP + 32;
const MODAL_READY: u32 = WM_APP + 33;
const PREVIOUS_APP: i32 = 10;
const NEXT_APP: i32 = 11;
const SEARCH_KEY: i32 = 12;
const GRID_KEY: i32 = 13;
const GRID_NUMPAD: i32 = 14;
const GO_BACK_KEY: i32 = 15;
const GO_FORWARD_KEY: i32 = 16;
const LAST_APP_KEY: i32 = 17;
const FIRST_TOP_NUMBER: i32 = 20;
const FIRST_NUMPAD_NUMBER: i32 = 30;
const TIMER: usize = 1;
const OUTLOOK_SYNC_TIMER: usize = 4;
const BROWSER_SEARCH_TIMER: usize = 6;
const REFRESH: Duration = Duration::from_millis(1100);
const TIMEOUT: Duration = Duration::from_millis(3500);
const TASKBAR_WAIT: Duration = Duration::from_millis(300);
const PAGE_SETTLE: Duration = Duration::from_millis(220);

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    static WORKER_REPLIES: WorkerReplies = WorkerReplies::default();
    static MODALS: RefCell<VecDeque<Modal>> = const { RefCell::new(VecDeque::new()) };
    static MODAL_ACTIVE: Cell<bool> = const { Cell::new(false) };
    static FILTER_MODAL: Cell<Option<HWND>> = const { Cell::new(None) };
    static PICKER_WATCH: Cell<Option<(HWND, HWND, HWND)>> = const { Cell::new(None) };
    static INPUT: RefCell<Input> = const { RefCell::new(Input {
        owner: HWND(std::ptr::null_mut()), active: false, swallowed: [false; 256],
        registered: [0; 256], search_key: None, search_held: None, opening_search: false,
        typeahead: Vec::new(),
    }) };
}

struct Input {
    owner: HWND,
    active: bool,
    swallowed: [bool; 256],
    registered: [u8; 256],
    search_key: Option<usize>,
    search_held: Option<usize>,
    opening_search: bool,
    typeahead: Vec<SearchStroke>,
}

struct SearchStroke {
    key: usize,
    scan: u32,
    shift: bool,
    caps: bool,
    alt_gr: bool,
    edit_command: bool,
}

struct Session {
    target: HWND,
    bounds: RECT,
    dpi: u32,
    keyboard_layout: HKL,
    current: u64,
    pending: Option<(u64, Instant)>,
    action: Option<(u64, Instant)>,
    hints: Vec<Hint>,
    geometry: Vec<RECT>,
    prefix: String,
    double_click: bool,
    status: String,
    refresh_at: Instant,
    apps: Vec<apps::AppGroup>,
    taskbar: TaskbarOrder,
    switching: Option<(HWND, Instant)>,
    grid: Option<overlay::Grid>,
}

impl Session {
    fn rebuild_hints(&mut self, alphabet: &str) -> bool {
        let hints = overlay::place_hints(&self.geometry, alphabet);
        let changed = self.hints != hints;
        self.hints = hints;
        changed
    }
}

enum TaskbarOrder {
    Unread,
    Reading {
        id: u64,
        deadline: Instant,
        steps: i32,
    },
    Ready(Vec<taskbar::Slot>),
}

struct OutlookSetup {
    id: u64,
    status: String,
    count: String,
    accounts: Vec<(String, u64)>,
    busy: bool,
}

struct PendingBrowserSearch {
    executable: String,
    query: String,
    deadline: Instant,
    ready: Option<(HWND, Instant)>,
}

struct App {
    window: HWND,
    overlay: HWND,
    status_overlay: HWND,
    last_app: Option<HWND>,
    instance: HINSTANCE,
    icon: HICON,
    config: Config,
    hotkey: Option<(i32, Hotkey)>,
    direct_search: Option<(i32, Hotkey)>,
    settings: Option<settings::Panel>,
    shortcuts_panel: Option<shortcuts_ui::ShortcutsPanel>,
    picker: Option<picker::Picker>,
    picker_worker: picker::Worker,
    outlook_discovery: Option<(u64, HWND)>,
    gmail_status: Option<(String, bool)>,
    messaging_status: [Option<(String, bool)>; 2],
    microsoft_status: Option<(String, bool)>,
    cloud_status: cloud_folders::Status,
    cloud_busy: bool,
    sync_requested: HashSet<IndexSource>,
    outlook_setup: Option<OutlookSetup>,
    picker_mouse: Option<HHOOK>,
    pending_browser_search: Option<PendingBrowserSearch>,
    taskbar: taskbar::Reader,
    mode_hotkeys: Vec<i32>,
    hook: Option<HHOOK>,
    unhook_at: Option<Instant>,
    session: Option<Session>,
    requests: Sender<Request>,
    replies: Receiver<Response>,
    action_ticket: Arc<AtomicU64>,
    serial: u64,
    taskbar_created: u32,
}

fn main() {
    unsafe {
        if let Err(error) = run() {
            message(
                HWND::default(),
                &format!("Indexer could not start.\n\n{error}"),
            );
        }
    }
}

unsafe fn run() -> Result<()> {
    let existing = FindWindowW(MAIN_CLASS, None).unwrap_or_default();
    if !existing.is_invalid() {
        let _ = PostMessageW(Some(existing), OPEN_SETTINGS, WPARAM(0), LPARAM(0));
        return Ok(());
    }
    let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
    let _com = ComThread;
    let instance = HINSTANCE(GetModuleHandleW(None)?.0);
    let icon = LoadIconW(Some(instance), PCWSTR(std::ptr::dangling::<u16>()))
        .or_else(|_| LoadIconW(None, IDI_INFORMATION))?;
    register(instance, MAIN_CLASS, Some(main_proc), icon)?;
    register(
        instance,
        OVERLAY_CLASS,
        Some(overlay_proc),
        HICON::default(),
    )?;
    settings::register(instance, icon)?;
    picker_ui::register(instance, icon)?;
    shortcuts_ui::register(instance, icon)?;
    email_preview::register(instance, icon)?;
    let window = CreateWindowExW(
        WS_EX_TOOLWINDOW,
        MAIN_CLASS,
        w!("Indexer"),
        WS_POPUP,
        0,
        0,
        0,
        0,
        None,
        None,
        Some(instance),
        None,
    )?;
    let overlay = CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE,
        OVERLAY_CLASS,
        w!("Indexer hints"),
        WS_POPUP,
        0,
        0,
        0,
        0,
        None,
        None,
        Some(instance),
        None,
    )?;
    let status_overlay = CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE,
        OVERLAY_CLASS,
        w!("Indexer status"),
        WS_POPUP,
        0,
        0,
        0,
        0,
        None,
        None,
        Some(instance),
        None,
    )?;
    let (requests, replies, action_ticket) = scan::start(window);
    let loaded = config::load();
    // Unreadable settings must not be treated as "every source is off": that would
    // delete the local indexes.
    let trusted = loaded.is_ok();
    let config = loaded.clone().unwrap_or_default();
    ui::apply_appearance(&config.appearance, None);
    let picker_worker = picker::Worker::start(
        window,
        config.recent_file_days,
        trusted.then(|| config.cloud_folders.clone()),
        trusted.then_some(config.messaging),
    );
    if trusted {
        picker_worker.prune_index(if config.outlook_search {
            config.outlook_inboxes.clone()
        } else {
            Vec::new()
        });
    }
    let mut app = App {
        window,
        overlay,
        status_overlay,
        last_app: None,
        instance,
        icon,
        config,
        hotkey: None,
        direct_search: None,
        settings: None,
        shortcuts_panel: None,
        picker: None,
        picker_worker,
        outlook_discovery: None,
        gmail_status: None,
        messaging_status: Default::default(),
        microsoft_status: None,
        cloud_status: Default::default(),
        cloud_busy: false,
        sync_requested: HashSet::new(),
        outlook_setup: None,
        picker_mouse: None,
        pending_browser_search: None,
        taskbar: taskbar::Reader::start(window),
        mode_hotkeys: Vec::new(),
        hook: None,
        unhook_at: None,
        session: None,
        requests,
        replies,
        action_ticket,
        serial: 0,
        taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
    };
    let registration = app
        .config
        .hotkey()
        .and_then(|key| app.stage_hotkey(Some(key), None, "Hint mode"));
    if let Ok(hotkey) = registration {
        app.hotkey = hotkey;
    }
    let direct = app
        .config
        .direct_search_hotkey()
        .and_then(|key| app.stage_hotkey(key, None, "Direct search"));
    if let Ok(hotkey) = direct {
        app.direct_search = hotkey;
    }
    app.update_tray(NIM_ADD);
    INPUT.with(|input| input.borrow_mut().owner = window);
    let warning = loaded
        .err()
        .or_else(|| registration.err())
        .or_else(|| direct.err());
    if app.config.outlook_search && !app.config.outlook_inboxes.is_empty() {
        app.refresh_outlook_index(true);
    }
    APP.with(|state| *state.borrow_mut() = Some(app));
    if warning.is_some() || std::env::args_os().any(|arg| arg == "--settings") {
        APP.with(|state| {
            state
                .borrow_mut()
                .as_mut()
                .unwrap()
                .open_settings(warning.as_deref().unwrap_or(""));
        });
    }
    let mut msg = MSG::default();
    loop {
        let status = GetMessageW(&mut msg, None, 0, 0).0;
        if status == -1 {
            return Err(windows::core::Error::from_thread());
        }
        if status == 0 {
            return Ok(());
        }
        let picker_handled = matches!(
            msg.message,
            WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP
        ) && APP.with(|state| {
            state
                .borrow_mut()
                .as_mut()
                .is_some_and(|app| app.picker_key(&msg))
        });
        drain_worker_replies();
        if picker_handled {
            continue;
        }
        let dialog = APP.with(|state| {
            state.borrow().as_ref().and_then(|app| {
                let root = GetAncestor(msg.hwnd, GA_ROOT);
                [
                    app.settings.as_ref().map(|panel| panel.window),
                    app.shortcuts_panel.as_ref().map(|panel| panel.window),
                    app.picker.as_ref().map(|picker| picker.panel.window),
                ]
                .into_iter()
                .flatten()
                .find(|&window| window == root)
            })
        });
        if dialog.is_some_and(|dialog| {
            IsWindow(Some(dialog)).as_bool() && IsDialogMessageW(dialog, &msg).as_bool()
        }) {
            continue;
        }
        let _ = TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
}

struct ComThread;

impl Drop for ComThread {
    fn drop(&mut self) {
        unsafe {
            CoUninitialize();
        }
    }
}

unsafe fn register(instance: HINSTANCE, name: PCWSTR, proc: WNDPROC, icon: HICON) -> Result<()> {
    if RegisterClassW(&WNDCLASSW {
        hInstance: instance,
        lpfnWndProc: proc,
        lpszClassName: name,
        hIcon: icon,
        hCursor: LoadCursorW(None, IDC_ARROW)?,
        ..Default::default()
    }) == 0
    {
        return Err(windows::core::Error::from_thread());
    }
    Ok(())
}

unsafe extern "system" fn overlay_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        _ => DefWindowProcW(hwnd, msg, w, l),
    }
}

unsafe extern "system" fn main_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if msg == WM_DESTROY {
        PostQuitMessage(0);
        return LRESULT(0);
    }
    let worker_reply = match msg {
        SCAN_READY => Some(WorkerReply::Scan),
        TASKBAR_READY => Some(WorkerReply::Taskbar),
        PICKER_REPLY => Some(WorkerReply::Picker),
        _ => None,
    };
    if let Some(reply) = worker_reply {
        WORKER_REPLIES.with(|pending| pending.notify(reply));
        drain_worker_replies();
        return LRESULT(0);
    }
    let handled = APP.with(|state| {
        let Ok(mut state) = state.try_borrow_mut() else {
            return false;
        };
        let Some(app) = state.as_mut() else {
            return false;
        };
        match msg {
            WM_HOTKEY if app.hotkey.is_some_and(|(id, _)| w.0 == id as usize) => app.toggle(),
            WM_HOTKEY if app.direct_search.is_some_and(|(id, _)| w.0 == id as usize) => {
                app.toggle_direct_search()
            }
            WM_HOTKEY if app.mode_hotkeys.contains(&(w.0 as i32)) => app.mode_hotkey(w.0 as i32),
            WM_TIMER if w.0 == TIMER => app.tick(),
            WM_TIMER if w.0 == BROWSER_SEARCH_TIMER => app.finish_browser_search(),
            WM_TIMER if w.0 == OUTLOOK_SYNC_TIMER => {
                if app.config.outlook_search
                    && !app.config.outlook_inboxes.is_empty()
                    && app.outlook_setup.as_ref().is_none_or(|setup| !setup.busy)
                {
                    app.refresh_outlook_index(true);
                }
            }
            NAV_KEY => app.key(w.0 as u32),
            PAGE_SCROLL => app.page_scroll(),
            TRAY if matches!(l.0 as u32, WM_RBUTTONUP | WM_CONTEXTMENU) => {
                app.dismiss();
                queue_modal(hwnd, Modal::Tray(hwnd));
            }
            MODAL_READY => {}
            TRAY if l.0 as u32 == WM_LBUTTONDBLCLK => app.open_settings(""),
            OPEN_SETTINGS => app.open_settings(""),
            SAVE_SETTINGS => app.save_settings(HWND(w.0 as *mut _)),
            SYNC_INDEX_SOURCE => {
                if let Some(&source) = IndexSource::ALL.get(l.0 as usize) {
                    app.sync_index_source(HWND(w.0 as *mut _), source);
                }
            }
            MESSAGING_CONNECT | MESSAGING_SYNC => {
                app.messaging_action(HWND(w.0 as *mut _), l.0 as usize, msg == MESSAGING_SYNC)
            }
            FILE_INDEX_INFO => {
                if let Some(panel) = app
                    .settings
                    .as_ref()
                    .filter(|panel| panel.window.0 as usize == w.0)
                {
                    app.picker_worker.inspect_storage(panel.window);
                    app.update_sync_buttons();
                }
            }
            PROFILE_IMPORT | PROFILE_EXPORT => {
                app.profile(HWND(w.0 as *mut _), msg == PROFILE_EXPORT)
            }
            OPEN_SHORTCUTS => app.open_shortcuts(HWND(w.0 as *mut _)),
            SAVE_SHORTCUTS => app.save_shortcuts(HWND(w.0 as *mut _)),
            OPEN_APPS => app.open_app_picker(HWND(w.0 as *mut _), l.0 as usize),
            PICKER_QUERY => app.picker_query(HWND(w.0 as *mut _), false),
            PICKER_SUGGEST => {
                if let Some(picker) = app
                    .picker
                    .as_mut()
                    .filter(|picker| picker.panel.window.0 as usize == w.0)
                {
                    picker.show_mail_suggestion();
                }
            }
            PICKER_FILTER => queue_modal(hwnd, Modal::MailFilters(HWND(w.0 as *mut _))),
            PICKER_CHOOSE => app.choose_picker(HWND(w.0 as *mut _), false),
            PICKER_CANCEL => app.cancel_picker(HWND(w.0 as *mut _)),
            OUTLOOK_INBOXES => app.list_outlook_inboxes(HWND(w.0 as *mut _)),
            GMAIL_CONNECT => queue_modal(hwnd, Modal::GoogleClient(HWND(w.0 as *mut _))),
            GMAIL_DISCONNECT | MICROSOFT_CONNECT | MICROSOFT_DISCONNECT => {
                app.change_mail_connection(HWND(w.0 as *mut _), msg);
            }
            PICKER_DEACTIVATED => app.dismiss_inactive_picker(HWND(w.0 as *mut _)),
            PICKER_OUTSIDE => app.dismiss_clicked_picker(HWND(w.0 as *mut _)),
            PICKER_MOVED => {
                if let Some(picker) = app.picker.as_ref().filter(|picker| {
                    picker.panel.window.0 as usize == w.0 && picker.mail_preview.is_some()
                }) {
                    let _ = picker.panel.position_preview();
                }
            }
            PICKER_SELECTION => {
                if let Some(picker) = app
                    .picker
                    .as_mut()
                    .filter(|picker| picker.panel.window.0 as usize == w.0)
                {
                    picker.refresh_mail_preview(&app.picker_worker, &mut app.serial);
                }
            }
            PICKER_PREVIEW_WHEEL => {
                if let Some(picker) = app.picker.as_ref().filter(|picker| {
                    picker.panel.window.0 as usize == w.0 && picker.mail_preview.is_some()
                }) {
                    picker.panel.scroll_preview_wheel(l.0 as i32);
                }
            }
            WM_CLOSE | WM_ENDSESSION if msg == WM_CLOSE || w.0 != 0 => app.shutdown(),
            event if event == app.taskbar_created && event != 0 => app.update_tray(NIM_ADD),
            _ => return false,
        }
        true
    });
    drain_worker_replies();
    run_pending_modals();
    if handled {
        LRESULT(0)
    } else {
        DefWindowProcW(hwnd, msg, w, l)
    }
}

unsafe fn drain_worker_replies() {
    APP.with(|app| {
        WORKER_REPLIES.with(|pending| {
            pending.drain(app, |app, source| match source {
                WorkerReply::Scan => {
                    app.sync_active_view(Instant::now());
                    app.drain_scan_replies();
                }
                WorkerReply::Taskbar => {
                    app.sync_active_view(Instant::now());
                    app.drain_taskbar();
                }
                WorkerReply::Picker => app.receive_picker(),
            })
        });
    });
}

enum Modal {
    Tray(HWND),
    MailFilters(HWND),
    GoogleClient(HWND),
    Notice {
        owner: HWND,
        title: PCWSTR,
        text: String,
        style: MESSAGEBOX_STYLE,
    },
}

unsafe fn queue_modal(window: HWND, modal: Modal) {
    MODALS.with(|queue| queue.borrow_mut().push_back(modal));
    let _ = PostMessageW(Some(window), MODAL_READY, WPARAM(0), LPARAM(0));
}

unsafe fn queue_warning(window: HWND, owner: HWND, text: String) {
    queue_modal(
        window,
        Modal::Notice {
            owner,
            title: w!("Indexer"),
            text,
            style: MB_OK | MB_ICONWARNING,
        },
    );
}

unsafe fn run_pending_modals() {
    if MODAL_ACTIVE.get()
        || MODALS.with(|queue| queue.borrow().is_empty())
        || !APP.with(|app| app.try_borrow_mut().is_ok_and(|state| state.is_some()))
    {
        return;
    }
    MODAL_ACTIVE.set(true);
    while let Some(modal) = MODALS.with(|queue| queue.borrow_mut().pop_front()) {
        // Modal Win32 APIs pump messages. Each request owns its data and enters
        // the modal loop with the application state available to those callbacks.
        match modal {
            Modal::Tray(window) => show_tray_menu(window),
            Modal::MailFilters(window) => show_mail_filter_menu(window),
            Modal::GoogleClient(window) => select_google_client(window),
            Modal::Notice {
                owner,
                title,
                text,
                style,
            } => {
                if IsWindow(Some(owner)).as_bool() {
                    MessageBoxW(Some(owner), PCWSTR(wide(&text).as_ptr()), title, style);
                }
            }
        }
        drain_worker_replies();
    }
    MODAL_ACTIVE.set(false);
}

unsafe fn show_tray_menu(window: HWND) {
    if !IsWindow(Some(window)).as_bool() {
        return;
    }
    let Ok(menu) = CreatePopupMenu() else {
        return;
    };
    let _ = AppendMenuW(menu, MF_STRING, 1, w!("Settings…"));
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
    let _ = AppendMenuW(menu, MF_STRING, 2, w!("Exit Indexer"));
    let mut cursor = POINT::default();
    let _ = GetCursorPos(&mut cursor);
    let _ = SetForegroundWindow(window);
    let choice = TrackPopupMenu(
        menu,
        TPM_RETURNCMD | TPM_RIGHTBUTTON,
        cursor.x,
        cursor.y,
        None,
        window,
        None,
    )
    .0;
    let _ = PostMessageW(Some(window), WM_NULL, WPARAM(0), LPARAM(0));
    let _ = DestroyMenu(menu);
    let command = match choice {
        1 => OPEN_SETTINGS,
        2 => WM_CLOSE,
        _ => return,
    };
    let _ = PostMessageW(Some(window), command, WPARAM(0), LPARAM(0));
}

unsafe fn show_mail_filter_menu(window: HWND) {
    let details = APP.with(|state| {
        let state = state.borrow();
        let picker = state.as_ref()?.picker.as_ref().filter(|picker| {
            picker.panel.window == window && matches!(picker.mode, picker::Mode::Search)
        })?;
        let raw = picker.panel.query();
        let query = mail_filter::Query::parse(mail_filter::scoped_text(&raw)?);
        Some((
            picker.panel.mail_filter_menu(),
            raw,
            query,
            picker.mail_match_mode,
        ))
    });
    let Some((menu, raw, mut query, mode)) = details else {
        return;
    };
    FILTER_MODAL.set(Some(window));
    let watch = PICKER_WATCH.replace(None);
    let selection = menu.choose(query.filters, mode);
    FILTER_MODAL.set(None);
    APP.with(|state| {
        let mut state = state.borrow_mut();
        let Some(app) = state.as_mut() else {
            return;
        };
        let Some(picker) = app
            .picker
            .as_mut()
            .filter(|picker| picker.panel.window == window)
        else {
            return;
        };
        if PICKER_WATCH.get().is_none() {
            PICKER_WATCH.set(watch);
        }
        let Some((filters, selected_mode)) = selection else {
            return;
        };
        if picker.panel.query() != raw {
            return;
        }
        let mode_changed = picker.mail_match_mode != selected_mode;
        picker.mail_match_mode = selected_mode;
        if query.filters != filters {
            query.filters = filters;
            let alias = raw
                .split_whitespace()
                .next()
                .unwrap_or(mail_filter::MAIL_ALIAS);
            picker.panel.set_query(&query.format(alias));
        }
        app.picker_query(window, mode_changed);
    });
}

unsafe fn select_google_client(window: HWND) {
    let valid = APP.with(|state| {
        state.borrow().as_ref().is_some_and(|app| {
            app.settings
                .as_ref()
                .is_some_and(|panel| panel.window == window)
        })
    });
    if !valid || !IsWindow(Some(window)).as_bool() {
        return;
    }
    let path = if indexer_core::builtin::google().is_some() {
        None
    } else {
        let Some(path) = settings::gmail_client_path(window) else {
            return;
        };
        Some(path)
    };
    APP.with(|state| {
        let state = state.borrow();
        if let Some(app) = state.as_ref()
            && let Some(panel) = app.settings.as_ref().filter(|panel| panel.window == window)
            && IsWindow(Some(window)).as_bool()
        {
            panel.mail_status(
                picker::CloudSource::Google,
                "Starting Google sign-in…",
                true,
            );
            app.picker_worker
                .connect_mail(picker::CloudLogin::Google(path));
        }
    });
}

unsafe extern "system" fn keyboard_proc(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code != HC_ACTION as i32 {
        return CallNextHookEx(None, code, w, l);
    }
    let key = &*(l.0 as *const KBDLLHOOKSTRUCT);
    let vk = key.vkCode as usize;
    if vk >= 256 || key.flags.contains(LLKHF_INJECTED) {
        return CallNextHookEx(None, code, w, l);
    }
    let swallow = INPUT.with(|state| {
        let mut state = state.borrow_mut();
        let key_up = key.flags.contains(LLKHF_UP);
        if is_page_key(VIRTUAL_KEY(vk as u16)) {
            if state.active && !key_up {
                let _ = PostMessageW(Some(state.owner), PAGE_SCROLL, WPARAM(0), LPARAM(0));
            }
            return false;
        }
        if key_up {
            if state.search_held == Some(vk) {
                state.search_held = None;
                return false;
            }
            return std::mem::replace(&mut state.swallowed[vk], false);
        }
        if state.swallowed[vk] || state.search_held == Some(vk) {
            return true;
        }
        if !state.active {
            return false;
        }
        let code = VIRTUAL_KEY(vk as u16);
        let down = |key: VIRTUAL_KEY| GetAsyncKeyState(i32::from(key.0)) < 0;
        let shift = down(VK_SHIFT);
        let control = down(VK_CONTROL);
        let alt = down(VK_MENU) || key.flags.contains(LLKHF_ALTDOWN);
        let win = down(VK_LWIN) || down(VK_RWIN);
        let alt_gr = control && alt && down(VK_RMENU);
        let modifiers = (if shift { MOD_SHIFT.0 } else { 0 })
            | (if control { MOD_CONTROL.0 } else { 0 })
            | (if alt { MOD_ALT.0 } else { 0 });
        if !state.opening_search
            && state.search_key == Some(vk)
            && !shift
            && !control
            && !alt
            && !win
        {
            // Let Windows deliver the registered hotkey, including foreground permission.
            state.search_held = Some(vk);
            state.opening_search = true;
            return false;
        }
        if state.opening_search && !win {
            let edit_command =
                control && !alt && matches!(vk as u8, b'A' | b'V' | b'X' | b'C' | b'Z');
            let character = matches!(code, VK_BACK | VK_SPACE | VK_ESCAPE)
                || matches!(vk, 0x30..=0x5a | 0x60..=0x6f | 0xba..=0xe2);
            if edit_command || (character && ((!control && !alt) || alt_gr)) {
                if state.typeahead.len() < 32 {
                    state.typeahead.push(SearchStroke {
                        key: vk,
                        scan: key.scanCode,
                        shift,
                        caps: GetKeyState(i32::from(VK_CAPITAL.0)) & 1 != 0,
                        alt_gr,
                        edit_command,
                    });
                }
                state.swallowed[vk] = true;
                return true;
            }
        }
        if state.registered[vk] & (1 << modifiers) != 0 {
            return false;
        }
        if matches!(
            code,
            VK_LWIN
                | VK_RWIN
                | VK_LSHIFT
                | VK_RSHIFT
                | VK_LCONTROL
                | VK_RCONTROL
                | VK_LMENU
                | VK_RMENU
                | VK_SHIFT
                | VK_CONTROL
                | VK_MENU
        ) || win
            || control
            || alt
            || !(0x08..=0xe2).contains(&vk)
            || matches!(
                code,
                VK_PRINT | VK_SNAPSHOT | VK_CAPITAL | VK_NUMLOCK | VK_SCROLL
            )
            || (0xa6..=0xb7).contains(&vk)
        {
            return false;
        }
        if PostMessageW(Some(state.owner), NAV_KEY, WPARAM(vk), LPARAM(0)).is_err() {
            return false;
        }
        state.swallowed[vk] = true;
        true
    });
    if swallow {
        LRESULT(1)
    } else {
        CallNextHookEx(None, code, w, l)
    }
}

fn is_page_key(key: VIRTUAL_KEY) -> bool {
    matches!(key, VK_PRIOR | VK_NEXT)
}

unsafe extern "system" fn picker_mouse_proc(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    let message = w.0 as u32;
    if code == HC_ACTION as i32
        && matches!(
            message,
            WM_LBUTTONDOWN
                | WM_RBUTTONDOWN
                | WM_MBUTTONDOWN
                | WM_XBUTTONDOWN
                | WM_MOUSEWHEEL
                | WM_MOUSEHWHEEL
        )
    {
        let swallowed = PICKER_WATCH.with(|picker| {
            let Some((owner, window, preview)) = picker.get() else {
                return false;
            };
            let event = &*(l.0 as *const MSLLHOOKSTRUCT);
            let contains = |target| {
                let mut area = RECT::default();
                GetWindowRect(target, &mut area).is_ok()
                    && (area.left..area.right).contains(&event.pt.x)
                    && (area.top..area.bottom).contains(&event.pt.y)
            };
            let over_preview = IsWindowVisible(preview).as_bool() && contains(preview);
            if matches!(message, WM_MOUSEWHEEL | WM_MOUSEHWHEEL) {
                if !over_preview || GetAncestor(WindowFromPoint(event.pt), GA_ROOT) != preview {
                    return false;
                }
                let delta = (event.mouseData >> 16) as i16 as i32;
                let delta = if message == WM_MOUSEHWHEEL {
                    -delta
                } else {
                    delta
                };
                return PostMessageW(
                    Some(owner),
                    PICKER_PREVIEW_WHEEL,
                    WPARAM(window.0 as usize),
                    LPARAM(delta as isize),
                )
                .is_ok();
            }
            if !over_preview && !contains(window) {
                let _ = PostMessageW(
                    Some(owner),
                    PICKER_OUTSIDE,
                    WPARAM(window.0 as usize),
                    LPARAM(0),
                );
            }
            false
        });
        if swallowed {
            return LRESULT(1);
        }
    }
    CallNextHookEx(None, code, w, l)
}

impl App {
    unsafe fn toggle(&mut self) {
        if self.picker.is_some() {
            self.close_picker();
            return;
        }
        if self.session.is_some() {
            self.dismiss();
            return;
        }
        let target = GetForegroundWindow();
        if target.is_invalid()
            || self
                .settings
                .as_ref()
                .is_some_and(|panel| panel.window == target)
            || self
                .shortcuts_panel
                .as_ref()
                .is_some_and(|panel| panel.window == target)
        {
            return;
        }
        let Some(bounds) = bounds(target) else {
            return;
        };
        if SetTimer(Some(self.window), TIMER, 55, None) == 0 {
            queue_warning(
                self.window,
                self.window,
                "Windows could not start keyboard navigation.".into(),
            );
            return;
        }
        if self.hook.is_none() {
            match SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), Some(self.instance), 0) {
                Ok(hook) => self.hook = Some(hook),
                Err(_) => {
                    let _ = KillTimer(Some(self.window), TIMER);
                    queue_warning(
                        self.window,
                        self.window,
                        "Windows could not start keyboard navigation.".into(),
                    );
                    return;
                }
            }
        }
        self.unhook_at = None;
        self.register_mode_keys(target);
        INPUT.with(|input| input.borrow_mut().active = true);
        self.session = Some(Session {
            target,
            bounds,
            dpi: GetDpiForWindow(target).max(96),
            keyboard_layout: keyboard_layout(target),
            current: 0,
            pending: None,
            action: None,
            hints: Vec::new(),
            geometry: Vec::new(),
            prefix: String::new(),
            double_click: false,
            status: "Reading this view…    Esc  close".into(),
            refresh_at: Instant::now(),
            apps: Vec::new(),
            taskbar: TaskbarOrder::Unread,
            switching: None,
            grid: None,
        });
        self.request_scan();
        self.render();
    }

    unsafe fn dismiss(&mut self) {
        self.action_ticket.store(0, Ordering::Release);
        if self.session.take().is_some() {
            let _ = self.requests.send(Request::ClearViews);
        }
        let _ = ShowWindow(self.overlay, SW_HIDE);
        let _ = ShowWindow(self.status_overlay, SW_HIDE);
        INPUT.with(|input| input.borrow_mut().active = false);
        self.unregister_mode_keys();
        if self.hook.is_some() {
            self.unhook_at = Some(Instant::now() + Duration::from_secs(2));
        }
    }

    fn request_scan(&mut self) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        if session.pending.is_some() || session.action.is_some() || session.switching.is_some() {
            return;
        }
        self.serial += 1;
        let id = self.serial;
        if self
            .requests
            .send(Request::Scan {
                id,
                window: session.target.0 as isize,
                bounds: session.bounds,
                visibility: scan::Visibility {
                    menus: self.config.show_menus,
                    window_buttons: self.config.show_window_buttons,
                },
            })
            .is_ok()
        {
            session.pending = Some((id, Instant::now()));
        }
        session.refresh_at = Instant::now() + REFRESH;
    }

    unsafe fn tick(&mut self) {
        let now = Instant::now();
        if self.unhook_at.is_some_and(|deadline| {
            now >= deadline
                || INPUT.with(|input| {
                    let input = input.borrow();
                    input.search_held.is_none() && !input.swallowed.contains(&true)
                })
        }) {
            if let Some(hook) = self.hook.take() {
                let _ = UnhookWindowsHookEx(hook);
            }
            INPUT.with(|input| {
                let mut input = input.borrow_mut();
                input.swallowed.fill(false);
                input.search_held = None;
            });
            self.unhook_at = None;
            if self.session.is_none() {
                let _ = KillTimer(Some(self.window), TIMER);
            }
        }
        self.sync_active_view(now);
        self.drain_scan_replies();
        self.drain_taskbar();
        if self.session.as_ref().is_some_and(|session| {
            matches!(&session.taskbar, TaskbarOrder::Reading { deadline, .. } if now >= *deadline)
        }) {
            self.finish_taskbar(Vec::new());
        }
        let Some(session) = self.session.as_mut() else {
            return;
        };
        if session
            .action
            .is_some_and(|(_, start)| now.duration_since(start) > TIMEOUT)
        {
            self.dismiss();
            self.notice("The control did not respond. Open hints again to continue.");
        } else if session
            .pending
            .is_some_and(|(_, start)| now.duration_since(start) > TIMEOUT)
        {
            session.pending = None;
            session.refresh_at = now + Duration::from_secs(12);
            if session.hints.is_empty() {
                session.status = "This view did not respond.    / grid    Esc".into();
                self.render();
            }
        } else if session.prefix.is_empty() && now >= session.refresh_at {
            self.request_scan();
        }
    }

    unsafe fn sync_active_view(&mut self, now: Instant) {
        let changed_layout = self.session.as_ref().and_then(|session| {
            let current = keyboard_layout(session.target);
            (session.switching.is_none()
                && session.target == GetForegroundWindow()
                && current != session.keyboard_layout)
                .then_some((session.target, current))
        });
        if let Some((target, layout)) = changed_layout {
            if let Some(session) = self.session.as_mut() {
                session.keyboard_layout = layout;
            }
            self.unregister_mode_keys();
            self.register_mode_keys(target);
        }
        if let Some(session) = self.session.as_ref() {
            if session.switching.is_some() {
                self.finish_switch(now);
            } else if session.target != GetForegroundWindow() {
                self.dismiss();
            } else if let Some(area) = bounds(session.target) {
                if area != session.bounds {
                    self.reload_view(session.target, area);
                }
            } else {
                self.dismiss();
            }
        }
    }

    unsafe fn page_scroll(&mut self) {
        if let Some(session) = self.session.as_ref() {
            if session.switching.is_some() {
                return;
            }
            if session.target == GetForegroundWindow() {
                self.refresh_after_input(PAGE_SETTLE, "Scrolling…    Esc close");
            } else {
                self.dismiss();
            }
        }
    }

    unsafe fn drain_scan_replies(&mut self) {
        while let Ok(reply) = self.replies.try_recv() {
            self.receive(reply);
        }
    }

    unsafe fn receive(&mut self, response: Response) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        if session.switching.is_some() {
            return;
        }
        match response {
            Response::View { id, targets }
                if session.pending.is_some_and(|(pending, _)| pending == id) =>
            {
                session.pending = None;
                if !session.prefix.is_empty() || session.action.is_some() {
                    return;
                }
                let mut changed = false;
                let status = match targets {
                    Ok(targets) => {
                        if session.geometry != targets {
                            session.geometry = targets;
                            changed = session.rebuild_hints(&self.config.alphabet);
                        }
                        let numbers = if self
                            .config
                            .app_shortcuts
                            .iter()
                            .any(|path| !path.is_empty())
                        {
                            "    0–9  shortcuts"
                        } else {
                            ""
                        };
                        let count = if session.hints.is_empty() {
                            "No hints".to_owned()
                        } else {
                            format!("{} hints", session.hints.len())
                        };
                        format!(
                            "{count}{double_click}    {}/{} apps{numbers}    {} search    / grid    Esc",
                            self.config.previous_app,
                            self.config.next_app,
                            self.config.file_search,
                            double_click = if self
                                .config
                                .double_click_key()
                                .is_ok_and(|key| key.is_some())
                            {
                                format!("    {} double-click", self.config.double_click)
                            } else {
                                String::new()
                            },
                        )
                    }
                    Err(reason) => {
                        changed = !session.geometry.is_empty();
                        session.geometry.clear();
                        session.rebuild_hints(&self.config.alphabet);
                        format!("{reason}    / grid    Esc")
                    }
                };
                session.current = id;
                let redraw = changed || session.status != status;
                if redraw {
                    session.status = status;
                }
                if redraw {
                    self.render();
                }
                self.read_taskbar();
            }
            Response::Action { id, next }
                if session.action.is_some_and(|(action, _)| action == id) =>
            {
                session.action = None;
                self.action_ticket.store(0, Ordering::Release);
                match next {
                    Ok(true) => {
                        session.refresh_at = Instant::now() + Duration::from_millis(150);
                    }
                    Ok(false) => self.dismiss(),
                    Err(reason) => {
                        session.status = reason;
                        session.refresh_at = Instant::now() + Duration::from_millis(600);
                        self.render();
                    }
                }
            }
            _ => {}
        }
    }

    unsafe fn key(&mut self, key: u32) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        if key == u32::from(VK_ESCAPE.0) {
            self.dismiss();
            return;
        }
        if session.switching.is_some() {
            return;
        }
        if session.target != GetForegroundWindow() {
            self.dismiss();
            return;
        }
        if session.action.is_some() {
            return;
        }
        if session.grid.is_some() {
            self.grid_key(VIRTUAL_KEY(key as u16));
            return;
        }
        if self.config.double_click_key() == Ok(Some(key)) {
            session.double_click = !session.double_click;
            session.prefix.clear();
            self.render();
            return;
        }
        if self.config.refresh_key() == Ok(key) {
            session.prefix.clear();
            session.double_click = false;

            session.rebuild_hints(&self.config.alphabet);
            self.request_scan();
            self.render();
            return;
        }
        if key == u32::from(VK_BACK.0) {
            session.prefix.pop();
            self.render();
            return;
        }
        if !(u32::from(b'A')..=u32::from(b'Z')).contains(&key) {
            return;
        }
        session.prefix.push(char::from(key as u8));
        if let Some(index) = session
            .hints
            .iter()
            .find(|hint| hint.label == session.prefix)
            .map(|hint| hint.index)
        {
            let double_click = std::mem::take(&mut session.double_click);
            let id = session.current;

            self.action_ticket.store(id, Ordering::Release);
            let _ = ShowWindow(self.overlay, SW_HIDE);
            if self
                .requests
                .send(Request::Act {
                    id,
                    window: session.target.0 as isize,
                    index,
                    double_click,
                })
                .is_err()
            {
                self.dismiss();
                return;
            }
            session.action = Some((id, Instant::now()));
            session.hints.clear();
            session.geometry.clear();

            session.prefix.clear();
            session.status = "Opening control…    Esc  close".into();
            return;
        } else if !session
            .hints
            .iter()
            .any(|hint| hint.label.starts_with(&session.prefix))
        {
            session.prefix.pop();
        }
        self.render();
    }

    unsafe fn refresh_after_input(&mut self, delay: Duration, status: &str) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        self.action_ticket.store(0, Ordering::Release);
        let redraw =
            !session.hints.is_empty() || session.grid.is_some() || session.status != status;

        session.grid = None;
        session.prefix.clear();
        session.double_click = false;
        session.current = 0;
        session.pending = None;
        session.action = None;
        session.hints.clear();
        session.geometry.clear();

        session.status = status.into();
        session.refresh_at = Instant::now() + delay;
        if redraw {
            self.render();
        }
    }

    unsafe fn grid_key(&mut self, key: VIRTUAL_KEY) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        let Some(grid) = session.grid.as_mut() else {
            return;
        };
        let grid_letters = &self.config.alphabet;
        let step = (3 * session.dpi as i32 / 96).max(1);
        match key {
            VK_UP => grid.nudge(0, -step),
            VK_DOWN => grid.nudge(0, step),
            VK_LEFT => grid.nudge(-step, 0),
            VK_RIGHT => grid.nudge(step, 0),
            VK_BACK => {
                if session.prefix.pop().is_none() {
                    grid.back(grid_letters, session.dpi);
                }
            }
            VK_RETURN => {
                let _ = ShowWindow(self.overlay, SW_HIDE);
                if click_point(session.target, grid.point, MouseClick::Single) {
                    self.refresh_after_input(
                        Duration::from_millis(180),
                        "Reading this view…    / grid    Esc",
                    );
                } else {
                    self.notice("Indexer could not click that point in the active window.");
                    self.render();
                }
                return;
            }
            key if u16::from(b'A') <= key.0 && key.0 <= u16::from(b'Z') => {
                session.prefix.push(char::from(key.0 as u8));
                if let Some((_, tile)) = grid
                    .tiles
                    .iter()
                    .find(|(label, _)| *label == session.prefix)
                {
                    grid.zoom(*tile, grid_letters, session.dpi);
                    session.prefix.clear();
                } else if !grid
                    .tiles
                    .iter()
                    .any(|(label, _)| label.starts_with(&session.prefix))
                {
                    session.prefix.pop();
                }
            }
            _ => return,
        }
        self.render();
    }

    unsafe fn render(&mut self) {
        let Some(session) = self.session.as_ref() else {
            return;
        };
        let typed;
        let status = if session.double_click {
            typed = format!(
                "Double-click next hint    {} cancel    Esc close{}",
                self.config.double_click,
                if session.prefix.is_empty() {
                    String::new()
                } else {
                    format!("    {}…", session.prefix)
                }
            );
            &typed
        } else if session.grid.is_some() {
            "Grid: letters zoom    Arrows move    Enter click    Backspace zoom out    / hints"
        } else if session.prefix.is_empty() {
            &session.status
        } else {
            typed = format!("{}…    Backspace  undo    Esc  close", session.prefix);
            &typed
        };
        let monitor = MonitorFromWindow(session.target, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let bottom_taskbar = GetMonitorInfoW(monitor, &mut info).as_bool()
            && info.rcWork.bottom < info.rcMonitor.bottom
            && info.rcWork.bottom > info.rcMonitor.top;
        let display_width = if bottom_taskbar {
            info.rcWork.right - info.rcWork.left
        } else {
            session.bounds.right - session.bounds.left
        };
        let legend = shortcut_legend(&self.config.app_shortcuts, display_width, session.dpi);
        let status = if legend.is_empty() {
            status.to_owned()
        } else {
            format!("{status}\n{legend}")
        };
        let mut detached = false;
        if bottom_taskbar {
            let area = RECT {
                left: info.rcWork.left,
                top: info.rcWork.top,
                right: info.rcWork.right,
                bottom: info.rcWork.bottom + (12 * session.dpi as i32 / 96),
            };
            detached = overlay::draw(
                self.status_overlay,
                area,
                &[],
                "",
                &status,
                session.dpi,
                None,
                &self.config.appearance,
            )
            .is_ok();
        }
        if !detached {
            let _ = ShowWindow(self.status_overlay, SW_HIDE);
        }
        if overlay::draw(
            self.overlay,
            session.bounds,
            &session.hints,
            &session.prefix,
            if detached { "" } else { &status },
            session.dpi,
            session.grid.as_ref(),
            &self.config.appearance,
        )
        .is_err()
        {
            self.dismiss();
        } else if detached {
            let _ = SetWindowPos(
                self.status_overlay,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }

    unsafe fn stage_hotkey(
        &self,
        desired: Option<Hotkey>,
        staged: Option<(i32, Hotkey)>,
        label: &str,
    ) -> std::result::Result<Option<(i32, Hotkey)>, String> {
        let Some(binding) = desired else {
            return Ok(None);
        };
        let used = [self.hotkey, self.direct_search, staged];
        if let Some(current) = used.into_iter().flatten().find(|(_, key)| *key == binding) {
            return Ok(Some(current));
        }
        let id = (1..=4)
            .find(|id| !used.into_iter().flatten().any(|(used, _)| *id == used))
            .ok_or_else(|| "No free shortcut slot.".to_owned())?;
        RegisterHotKey(
            Some(self.window),
            id,
            binding.modifiers | MOD_NOREPEAT,
            binding.key,
        )
        .map_err(|_| format!("{label} shortcut is reserved or already in use."))?;
        Ok(Some((id, binding)))
    }

    unsafe fn release_unused_hotkeys(
        &self,
        old: [Option<(i32, Hotkey)>; 2],
        keep: [Option<(i32, Hotkey)>; 2],
    ) {
        for binding in old.into_iter().flatten() {
            if !keep.contains(&Some(binding)) {
                let _ = UnregisterHotKey(Some(self.window), binding.0);
            }
        }
    }

    unsafe fn toggle_direct_search(&mut self) {
        if self
            .picker
            .as_ref()
            .is_some_and(|picker| matches!(picker.mode, picker::Mode::Search))
        {
            self.close_picker();
        } else {
            self.open_picker(picker::Mode::Search, GetForegroundWindow());
        }
    }

    unsafe fn open_settings(&mut self, warning: &str) {
        self.dismiss();
        if let Some(panel) = self
            .settings
            .as_ref()
            .filter(|panel| IsWindow(Some(panel.window)).as_bool())
        {
            let _ = ShowWindow(panel.window, SW_RESTORE);
            let _ = SetForegroundWindow(panel.window);
            return;
        }
        match settings::Panel::open(self.instance, self.window, &self.config, warning) {
            Ok(mut panel) => {
                for (source, status) in [
                    (picker::CloudSource::Google, &self.gmail_status),
                    (picker::CloudSource::Microsoft, &self.microsoft_status),
                ] {
                    if let Some((status, busy)) = status {
                        panel.mail_status(source, status, *busy);
                    }
                }
                if let Some(apps) = self.picker_worker.cached_apps() {
                    panel.set_mail_apps(&apps, self.config.preferred_mail_app.as_ref());
                } else {
                    self.serial += 1;
                    self.picker_worker
                        .send(picker::Request::MailApps { id: self.serial });
                }
                panel.cloud_status(
                    &self.picker_worker.cloud_folders.snapshot(),
                    &self.cloud_status,
                    self.cloud_busy,
                );
                self.settings = Some(panel);
                self.show_messaging_status();
                if self.outlook_setup.is_none()
                    && self.config.outlook_search
                    && !self.config.outlook_inboxes.is_empty()
                {
                    self.serial += 1;
                    self.outlook_setup = Some(OutlookSetup {
                        id: self.serial,
                        status: "Save to refresh Indexer’s Outlook index.".into(),
                        count: "Reading the saved index count…".into(),
                        accounts: Vec::new(),
                        busy: false,
                    });
                    self.picker_worker.inspect_index(
                        self.serial,
                        self.config.outlook_inboxes.clone(),
                        self.config.outlook_scope(),
                    );
                }
                self.show_outlook_setup();
            }
            Err(error) => queue_warning(
                self.window,
                self.window,
                format!("Could not open settings. {error}"),
            ),
        }
    }

    unsafe fn save_settings(&mut self, window: HWND) {
        let Some(panel) = self
            .settings
            .as_ref()
            .filter(|panel| panel.window == window)
        else {
            return;
        };
        let mut config = match panel.read(&self.config) {
            Ok(config) => config,
            Err(error) => {
                panel.status(&error);
                return;
            }
        };
        let result = config.validate().and_then(|_| {
            self.probe_app_keys(&config)?;
            let before = [self.hotkey, self.direct_search];
            let direct_key = config.direct_search_hotkey()?;
            let activate = self.stage_hotkey(Some(config.hotkey()?), None, "Hint mode")?;
            let direct = match self.stage_hotkey(direct_key, activate, "Direct search") {
                Ok(staged) => staged,
                Err(error) => {
                    self.release_unused_hotkeys([activate, None], before);
                    return Err(error);
                }
            };
            let after = [activate, direct];
            if let Err(error) = config::save(&config) {
                self.release_unused_hotkeys(after, before);
                return Err(format!("Could not save settings. {error}"));
            }
            self.release_unused_hotkeys(before, after);
            self.hotkey = activate;
            self.direct_search = direct;
            Ok(())
        });
        let panel = self.settings.as_mut().unwrap();
        match result {
            Ok(()) => {
                let check_outlook = panel.email_page_is_open()
                    || self.config.outlook_search != config.outlook_search
                    || self.config.outlook_inboxes != config.outlook_inboxes
                    || self.config.outlook_scope() != config.outlook_scope();
                if self.config.cloud_folders != config.cloud_folders {
                    self.picker_worker
                        .cloud_folders
                        .configure(config.cloud_folders.clone());
                }
                for source in messaging::Source::ALL {
                    let enabled = config.messaging.enabled(source);
                    if enabled != self.config.messaging.enabled(source) {
                        self.picker_worker.messaging[source as usize].enable(enabled);
                    }
                }
                self.config = config;
                panel.imported_shortcuts = None;
                ui::apply_appearance(&self.config.appearance, Some(panel.window));
                if let Some(shortcuts) = self.shortcuts_panel.as_ref() {
                    ui::refresh_theme(shortcuts.window);
                }
                if let Some(picker) = self.picker.as_ref() {
                    picker.panel.refresh_theme();
                }
                panel.status("Settings saved.");
                if check_outlook {
                    self.refresh_outlook_index(false);
                }
                self.update_tray(NIM_MODIFY);
                self.update_sync_buttons();
                self.show_messaging_status();
            }
            Err(error) => panel.status(&error),
        }
    }

    unsafe fn refresh_outlook_index(&mut self, automatic: bool) {
        let inboxes = if self.config.outlook_search {
            self.config.outlook_inboxes.clone()
        } else {
            Vec::new()
        };
        self.serial += 1;
        let id = self.serial;
        let status = if !self.config.outlook_search {
            "Outlook search is off.".into()
        } else if inboxes.is_empty() {
            "Add at least one Outlook account and save.".into()
        } else {
            format!(
                "Indexing Outlook… 0 of {} accounts processed",
                inboxes.len()
            )
        };
        let prior_count = self.outlook_setup.as_ref().map(|setup| setup.count.clone());
        let prior_accounts = if automatic {
            self.outlook_setup
                .as_ref()
                .map_or_else(Vec::new, |setup| setup.accounts.clone())
        } else {
            Vec::new()
        };
        let should_inspect = automatic && prior_count.is_none();
        self.outlook_setup = Some(OutlookSetup {
            id,
            status,
            count: if inboxes.is_empty() {
                "Clearing the local index…".into()
            } else if automatic {
                prior_count.unwrap_or_else(|| "Reading the saved index count…".into())
            } else {
                "Checking mail in the selected folders…".into()
            },
            busy: true,
            accounts: prior_accounts,
        });
        self.show_outlook_setup();
        self.update_sync_buttons();
        if inboxes.is_empty() {
            let _ = KillTimer(Some(self.window), OUTLOOK_SYNC_TIMER);
        } else {
            let _ = SetTimer(Some(self.window), OUTLOOK_SYNC_TIMER, 60_000, None);
            if should_inspect {
                self.picker_worker
                    .inspect_index(id, inboxes.clone(), self.config.outlook_scope());
            }
        }
        self.picker_worker
            .refresh_index(id, inboxes, self.config.outlook_scope(), automatic);
    }

    unsafe fn show_outlook_setup(&self) {
        if let (Some(panel), Some(setup)) = (&self.settings, &self.outlook_setup)
            && IsWindow(Some(panel.window)).as_bool()
        {
            panel.outlook_status(&setup.status, &setup.count, &setup.accounts);
        }
    }

    unsafe fn profile(&mut self, window: HWND, export: bool) {
        let Some(path) = settings::take_profile_path() else {
            return;
        };
        let Some(panel) = self
            .settings
            .as_mut()
            .filter(|panel| panel.window == window)
        else {
            return;
        };
        let result = if export {
            panel
                .read(&self.config)
                .and_then(|mut profile| {
                    profile.validate()?;
                    config::export_yaml(&path, &profile)
                })
                .map(|_| "YAML profile exported.")
        } else {
            config::import_yaml(&path).map(|profile| {
                settings::fill_settings(window, &profile);
                panel.set_mail_apps(
                    &panel.mail_apps.clone(),
                    profile.preferred_mail_app.as_ref(),
                );
                let network = config::network_shortcuts(&profile.app_shortcuts);
                panel.imported_shortcuts = Some(profile.app_shortcuts);
                self.shortcuts_panel = None;
                if network > 0 {
                    "Check App shortcuts before saving: some run from the network."
                } else {
                    "YAML profile loaded. Save to apply."
                }
            })
        };
        match result {
            Ok(status) => panel.status(status),
            Err(error) => panel.status(&error),
        }
    }

    unsafe fn open_shortcuts(&mut self, parent: HWND) {
        if let Some(panel) = self
            .shortcuts_panel
            .as_ref()
            .filter(|panel| IsWindow(Some(panel.window)).as_bool())
        {
            let _ = ShowWindow(panel.window, SW_RESTORE);
            let _ = SetForegroundWindow(panel.window);
            return;
        }
        let mut config = self.config.clone();
        if let Some(shortcuts) = self
            .settings
            .as_ref()
            .filter(|panel| panel.window == parent)
            .and_then(|panel| panel.imported_shortcuts.as_ref())
        {
            config.app_shortcuts = shortcuts.clone();
        }
        match shortcuts_ui::ShortcutsPanel::open(self.instance, self.window, parent, &config) {
            Ok(panel) => self.shortcuts_panel = Some(panel),
            Err(error) => queue_warning(
                self.window,
                parent,
                format!("Could not open app shortcuts. {error}"),
            ),
        }
    }

    unsafe fn save_shortcuts(&mut self, window: HWND) {
        let Some(panel) = self
            .shortcuts_panel
            .as_ref()
            .filter(|panel| panel.window == window)
        else {
            return;
        };
        let staged = self
            .settings
            .as_mut()
            .and_then(|panel| panel.imported_shortcuts.as_mut());
        let pending_import = staged.is_some();
        let result = panel.read().and_then(|app_shortcuts| {
            if let Some(staged) = staged {
                *staged = app_shortcuts;
                return Ok(());
            }
            let candidate = Config {
                app_shortcuts,
                ..self.config.clone()
            };
            config::save(&candidate)
                .map_err(|error| format!("Could not save app shortcuts. {error}"))?;
            self.config = candidate;
            Ok(())
        });
        match result {
            Ok(()) if pending_import => {
                panel.status("App shortcuts updated. Save in Settings to apply.")
            }
            Ok(()) => panel.status("Saved. Press a number while hints are active."),
            Err(error) => panel.status(&error),
        }
    }

    unsafe fn open_app_picker(&mut self, parent: HWND, digit: usize) {
        if digit > 9
            || !self
                .shortcuts_panel
                .as_ref()
                .is_some_and(|panel| panel.window == parent)
        {
            return;
        }
        self.open_picker(picker::Mode::Apps { parent, digit }, parent);
    }

    unsafe fn open_picker(&mut self, mode: picker::Mode, anchor: HWND) {
        self.dismiss();
        self.close_picker();
        self.cancel_browser_search();
        let (title, prompt, scopes) = match mode {
            picker::Mode::Search => (
                "Indexer".to_owned(),
                "Search by name or try a pattern like *.pdf…",
                Some(
                    if self.config.outlook_search
                        || gmail::connected()
                        || microsoft_mail::connected()
                    {
                        "?? Web   ·   @m Mail   ·   @a Apps   ·   @d Files"
                    } else {
                        "?? Web   ·   @a Apps   ·   @d Files"
                    },
                ),
            ),
            picker::Mode::Apps { digit, .. } => (
                format!("Choose an app for {digit}"),
                "Filter installed apps",
                None,
            ),
        };
        let panel = match picker_ui::PickerPanel::open(
            self.instance,
            self.window,
            anchor,
            &title,
            prompt,
            scopes,
        ) {
            Ok(panel) => panel,
            Err(error) => {
                self.notice(&format!("Could not open the picker. {error}"));
                return;
            }
        };
        let mut picker = picker::Picker {
            panel,
            anchor,
            mode,
            pending: 0,
            query: String::new(),
            apps: None,
            visible: Vec::new(),
            mail_index_count: None,
            mail_match_mode: mail_filter::MatchMode::default(),
            local_mail_capped: false,
            cloud_index_unavailable: false,
            mail_preview: None,
            suggestions: Default::default(),
        };
        match mode {
            picker::Mode::Search if self.config.recent_file_days == 0 => {
                picker.show(Vec::new(), "↑↓ Select    Enter Open    Esc Close");
            }
            picker::Mode::Search => {
                self.serial += 1;
                picker.pending = self.serial;
                picker.show_search(None, None);
                self.picker_worker.send(picker::Request::Search {
                    id: picker.pending,
                    query: String::new(),
                    recent_days: self.config.recent_file_days,
                    scope: picker::Scope::General,
                });
            }
            picker::Mode::Apps { .. } if self.picker_worker.cached_apps().is_some() => {
                picker.apps = self.picker_worker.cached_apps();
                picker.filter_apps();
            }
            picker::Mode::Apps { .. } => {
                picker.panel.set_status("Reading the Windows apps list…");
                self.serial += 1;
                picker.pending = self.serial;
                self.picker_worker
                    .send(picker::Request::Apps { id: picker.pending });
            }
        }
        if matches!(mode, picker::Mode::Search) {
            PICKER_WATCH.with(|watch| {
                watch.set(Some((
                    self.window,
                    picker.panel.window,
                    picker.panel.preview_window(),
                )))
            });
            self.picker_mouse =
                SetWindowsHookExW(WH_MOUSE_LL, Some(picker_mouse_proc), Some(self.instance), 0)
                    .ok();
        }
        self.picker = Some(picker);
    }

    unsafe fn picker_key(&mut self, msg: &MSG) -> bool {
        let Some(picker) = self.picker.as_mut() else {
            return false;
        };
        let window = picker.panel.window;
        let root = GetAncestor(msg.hwnd, GA_ROOT);
        if root != window && root != picker.panel.preview_window() {
            return false;
        }
        let key = VIRTUAL_KEY(msg.wParam.0 as u16);
        if msg.message != WM_KEYDOWN {
            return false;
        }
        if matches!(key, VK_TAB | VK_LEFT | VK_RIGHT)
            && picker.panel.query_caret_at_end()
            && [VK_SHIFT, VK_CONTROL, VK_MENU, VK_LWIN, VK_RWIN]
                .into_iter()
                .all(|modifier| GetKeyState(i32::from(modifier.0)) >= 0)
        {
            picker.show_mail_suggestion();
            if key == VK_TAB {
                if let Some(completed) = picker.selected_mail_suggestion() {
                    picker.panel.set_query(completed);
                    self.picker_query(window, false);
                    return true;
                }
            } else if picker.move_mail_suggestion(key == VK_RIGHT) {
                return true;
            }
        }
        if key == VK_L
            && GetKeyState(i32::from(VK_CONTROL.0)) < 0
            && mail_app::wants_spark(self.config.preferred_mail_app.as_ref())
            && let Some(picker::Entry::Mail(message)) = picker
                .panel
                .selected()
                .and_then(|row| picker.visible.get(row))
        {
            let status = mail_app::remember_spark_link(window, message)
                .map_or_else(|error| error, |_| "Spark link saved for this email.".into());
            picker.panel.set_status(&status);
            return true;
        }
        match key {
            VK_ESCAPE => self.cancel_picker(window),
            VK_RETURN
                if matches!(picker.mode, picker::Mode::Search)
                    && GetKeyState(i32::from(VK_CONTROL.0)) < 0 =>
            {
                self.choose_picker(window, true)
            }
            VK_RETURN if picker.panel.filter_has_focus() => {
                queue_modal(self.window, Modal::MailFilters(window))
            }
            VK_RETURN => self.choose_picker(window, false),
            VK_UP | VK_DOWN => {
                picker.panel.move_selection(key == VK_DOWN);
                picker.refresh_mail_preview(&self.picker_worker, &mut self.serial);
            }
            VK_PRIOR | VK_NEXT if picker.mail_preview.is_some() => {
                picker.panel.scroll_preview(key == VK_NEXT);
            }
            _ => return false,
        }
        true
    }

    unsafe fn picker_query(&mut self, window: HWND, force: bool) {
        let Some(picker) = self
            .picker
            .as_mut()
            .filter(|picker| picker.panel.window == window)
        else {
            return;
        };
        let query = picker.panel.query();
        picker.show_mail_suggestion();
        if !force && query == picker.query {
            return;
        }
        picker.close_mail_preview(&self.picker_worker);
        picker.query = query;
        let (scope, query) = picker::scoped_query(&picker.query);
        let search = matches!(picker.mode, picker::Mode::Search);
        let mail = (search && scope == picker::Scope::Mail).then(|| {
            let mut mail = mail_filter::Query::parse(query);
            mail.match_mode = picker.mail_match_mode;
            mail
        });
        let include_outlook = self.config.outlook_search && !self.config.outlook_inboxes.is_empty();
        let common_mail_alias = picker.query.split_whitespace().next().is_some_and(|alias| {
            alias.eq_ignore_ascii_case("@m") || alias.eq_ignore_ascii_case("@mail")
        });
        let include_cloud = mail.is_some()
            && common_mail_alias
            && (gmail::connected() || microsoft_mail::connected());
        picker.panel.show_mail_filters(
            mail.as_ref()
                .filter(|_| include_outlook || include_cloud)
                .map(|mail| (mail.filters, mail.match_mode)),
        );
        if search && let picker::Scope::Messages(source) = scope {
            self.picker_worker.cancel();
            picker.pending = 0;
            let preferences = self.config.messaging;
            let ready = messaging::Source::ALL.into_iter().any(|candidate| {
                source.is_none_or(|selected| selected == candidate)
                    && preferences.enabled(candidate)
                    && candidate.connected()
            });
            if !ready {
                picker.show(
                    Vec::new(),
                    "Connect and enable a source in Settings → Search → Messaging.",
                );
            } else if query.is_empty() {
                picker.show(
                    Vec::new(),
                    "Type words from a message, sender or conversation.",
                );
            } else {
                self.serial += 1;
                picker.pending = self.serial;
                self.picker_worker.send(picker::Request::Messages {
                    id: picker.pending,
                    query: query.to_owned(),
                    source,
                    preferences,
                });
                picker.show(Vec::new(), "Searching local messages…");
            }
            return;
        }
        if search && scope == picker::Scope::Web {
            self.picker_worker.cancel();
            picker.pending = 0;
            if query.is_empty() {
                picker.show(Vec::new(), "Type a web search query.");
            } else {
                picker.show(
                    vec![picker::Entry::WebSearch(query.to_owned())],
                    "Enter Search in browser",
                );
            }
            return;
        }
        if let Some(mail) = mail {
            self.picker_worker.cancel();
            picker.pending = 0;
            picker.mail_index_count = None;
            picker.local_mail_capped = false;
            picker.cloud_index_unavailable = false;
            let (status, index_status) = if !include_outlook && !include_cloud {
                let status = if common_mail_alias {
                    "Add an account in Settings → Search → Email accounts."
                } else {
                    "Choose your Outlook accounts in Settings → Search → Email accounts."
                };
                (status, String::new())
            } else if mail.invalid_date {
                (
                    "Use date: YYYY-MM-DD or date: last seven days.",
                    String::new(),
                )
            } else if !mail.metadata_terms().has_filters()
                && (mail.text.is_empty() || (mail.text.contains('"') && mail.terms().is_empty()))
                && (mail.filters.field == mail_filter::Field::Body
                    || (mail.filters.received == mail_filter::Received::Anytime
                        && mail.filters.attachments == mail_filter::Attachments::Either))
            {
                (
                    "Type email search terms or select a date or attachment filter.",
                    "Waiting for a query".to_owned(),
                )
            } else {
                self.serial += 1;
                picker.pending = self.serial;
                self.picker_worker
                    .send_outlook(picker::OutlookRequest::Mail {
                        id: picker.pending,
                        query: mail,
                        inboxes: if include_outlook {
                            self.config.outlook_inboxes.clone()
                        } else {
                            Vec::new()
                        },
                        scope: self.config.outlook_scope(),
                        include_cloud,
                    });
                ("Searching mail…", "Reading Indexer’s index…".to_owned())
            };
            picker.show(Vec::new(), status);
            picker.panel.set_index_status(&index_status);
            return;
        }
        if search
            && scope == picker::Scope::General
            && let Some(result) = calculator::calculate(query)
        {
            self.picker_worker.cancel();
            picker.pending = 0;
            match result {
                Ok(result) => picker.show(
                    vec![picker::Entry::Calculation(result)],
                    "Enter Copy result",
                ),
                Err(error) => picker.show(Vec::new(), error),
            }
            return;
        }
        match picker.mode {
            picker::Mode::Search
                if query.is_empty()
                    && scope != picker::Scope::Apps
                    && self.config.recent_file_days == 0 =>
            {
                self.picker_worker.cancel();
                picker.pending = 0;
                picker.show(
                    Vec::new(),
                    if scope == picker::Scope::Files {
                        "Type a file name or pattern such as *.pdf."
                    } else {
                        "↑↓ Select    Enter Open    Esc Close"
                    },
                );
            }
            picker::Mode::Search => {
                self.serial += 1;
                picker.pending = self.serial;
                let query = query.to_owned();
                picker.show_search(None, self.picker_worker.cached_apps());
                self.picker_worker.send(picker::Request::Search {
                    id: picker.pending,
                    query,
                    recent_days: self.config.recent_file_days,
                    scope,
                });
            }
            picker::Mode::Apps { .. } => picker.filter_apps(),
        }
    }

    unsafe fn list_outlook_inboxes(&mut self, window: HWND) {
        let Some(panel) = self
            .settings
            .as_ref()
            .filter(|panel| panel.window == window)
        else {
            return;
        };
        self.serial += 1;
        self.outlook_discovery = Some((self.serial, window));
        panel.status("Reading classic Outlook inbox names…");
        self.picker_worker
            .send_outlook(picker::OutlookRequest::Inboxes { id: self.serial });
    }

    unsafe fn change_mail_connection(&mut self, window: HWND, command: u32) {
        use picker::{CloudLogin, CloudSource};
        let Some(panel) = self
            .settings
            .as_ref()
            .filter(|panel| panel.window == window)
        else {
            return;
        };
        let source = if matches!(command, GMAIL_CONNECT | GMAIL_DISCONNECT) {
            CloudSource::Google
        } else {
            CloudSource::Microsoft
        };
        match command {
            MICROSOFT_CONNECT => {
                let id = panel.microsoft_client_id();
                if !microsoft_mail::valid_client_id(&id) {
                    panel.mail_status(
                        source,
                        "Enter your Microsoft Entra Application (client) ID.",
                        false,
                    );
                    return;
                }
                panel.mail_status(source, "Starting Microsoft sign-in…", true);
                self.picker_worker.connect_mail(CloudLogin::Microsoft(id));
            }
            _ => {
                panel.mail_status(source, "Disconnecting account…", true);
                self.picker_worker.disconnect_mail(source);
            }
        }
    }

    unsafe fn show_messaging_status(&self) {
        let Some(panel) = self.settings.as_ref() else {
            return;
        };
        for source in messaging::Source::ALL {
            if let Some((status, _)) = &self.messaging_status[source as usize] {
                panel.messaging_status(
                    source,
                    self.source_sync_state(IndexSource::from_messaging(source)),
                    status,
                );
            }
        }
    }

    unsafe fn messaging_action(&mut self, window: HWND, index: usize, sync: bool) {
        let Some(source) = messaging::Source::ALL.get(index).copied() else {
            return;
        };
        let Some(panel) = self
            .settings
            .as_ref()
            .filter(|panel| panel.window == window)
        else {
            return;
        };
        let connected = source.connected();
        let index_source = IndexSource::from_messaging(source);
        let state = self.source_sync_state(index_source);
        if sync {
            self.request_index_sync(index_source);
            return;
        }
        let worker = &self.picker_worker.messaging[index];
        let status = if connected {
            worker.disconnect();
            "Clearing local messages…"
        } else {
            if state.busy {
                return;
            }
            let Some(registration) = source.registration() else {
                panel.messaging_status(source, state, source.registration_required());
                return;
            };
            worker.connect(registration);
            "Waiting for authorization in your browser…"
        };
        self.messaging_status[index] = Some((status.into(), true));
        self.show_messaging_status();
    }

    fn source_sync_state(&self, source: IndexSource) -> SyncStatus {
        let (available, busy) = match source {
            IndexSource::CloudFolders => (
                self.config
                    .cloud_folders
                    .values()
                    .any(|folder| folder.enabled),
                self.cloud_busy,
            ),
            IndexSource::Outlook => (
                self.config.outlook_search && !self.config.outlook_inboxes.is_empty(),
                self.outlook_setup.as_ref().is_some_and(|setup| setup.busy),
            ),
            IndexSource::Gmail => (
                gmail::connected(),
                self.gmail_status.as_ref().is_some_and(|(_, busy)| *busy),
            ),
            IndexSource::MicrosoftMail => (
                microsoft_mail::connected(),
                self.microsoft_status
                    .as_ref()
                    .is_some_and(|(_, busy)| *busy),
            ),
            IndexSource::Slack | IndexSource::Teams => {
                let provider = source.messaging().unwrap();
                (
                    self.config.messaging.enabled(provider) && provider.connected(),
                    self.messaging_status[provider as usize]
                        .as_ref()
                        .is_some_and(|(_, busy)| *busy),
                )
            }
        };
        SyncStatus {
            available,
            busy: busy || self.sync_requested.contains(&source),
        }
    }

    unsafe fn update_sync_buttons(&self) {
        if let Some(panel) = self
            .settings
            .as_ref()
            .filter(|panel| panel.information_page_is_open())
        {
            for source in IndexSource::ALL {
                panel.sync_button(source, self.source_sync_state(source));
            }
        }
    }

    unsafe fn sync_index_source(&mut self, window: HWND, source: IndexSource) {
        if self
            .settings
            .as_ref()
            .is_some_and(|panel| panel.window == window && panel.information_page_is_open())
        {
            self.request_index_sync(source);
        }
    }

    unsafe fn request_index_sync(&mut self, source: IndexSource) {
        if !self.source_sync_state(source).can_start() {
            return;
        }
        self.sync_requested.insert(source);
        if let Some(panel) = self.settings.as_ref() {
            panel.sync_message(&format!("Syncing {}…", source.label()));
        }
        match source {
            IndexSource::CloudFolders => self.picker_worker.cloud_folders.sync_now(),
            IndexSource::Outlook => self.refresh_outlook_index(false),
            IndexSource::Gmail => self
                .picker_worker
                .sync_mail_now(picker::CloudSource::Google),
            IndexSource::MicrosoftMail => self
                .picker_worker
                .sync_mail_now(picker::CloudSource::Microsoft),
            IndexSource::Slack | IndexSource::Teams => {
                let provider = source.messaging().unwrap();
                self.messaging_status[provider as usize] = Some(("Starting sync…".into(), true));
                self.picker_worker.messaging[provider as usize].refresh();
                self.show_messaging_status();
            }
        }
        self.update_sync_buttons();
    }

    unsafe fn finish_manual_sync(&mut self, source: IndexSource, message: &str) {
        if self.sync_requested.remove(&source)
            && let Some(panel) = self.settings.as_ref()
        {
            panel.sync_message(message);
        }
        self.update_sync_buttons();
    }

    unsafe fn refresh_visible_information(&self) {
        if let Some(panel) = self
            .settings
            .as_ref()
            .filter(|panel| panel.shows_index_storage())
        {
            self.picker_worker.inspect_storage(panel.window);
        }
    }

    unsafe fn receive_picker(&mut self) {
        while let Ok(reply) = self.picker_worker.replies.try_recv() {
            match &reply {
                picker::Reply::MessagingStatus {
                    source,
                    status,
                    busy,
                } => {
                    self.messaging_status[*source as usize] = Some((status.clone(), *busy));
                    if !busy {
                        self.finish_manual_sync(
                            IndexSource::from_messaging(*source),
                            &format!("{} · {status}", source.label()),
                        );
                        self.refresh_visible_information();
                    } else {
                        self.update_sync_buttons();
                    }
                    self.show_messaging_status();
                    continue;
                }
                picker::Reply::CloudFolders { status, busy } => {
                    self.cloud_status = status.clone();
                    self.cloud_busy = *busy;
                    if let Some(panel) = self.settings.as_ref() {
                        panel.cloud_status(
                            &self.picker_worker.cloud_folders.snapshot(),
                            status,
                            *busy,
                        );
                    }
                    if !busy {
                        let message = if status.is_empty() {
                            "No enabled cloud folders are available."
                        } else if status.values().any(|folder| folder.incomplete) {
                            "Cloud sync finished. Some folders were unavailable."
                        } else {
                            "Cloud folders synced."
                        };
                        self.finish_manual_sync(IndexSource::CloudFolders, message);
                        self.refresh_visible_information();
                    } else {
                        self.update_sync_buttons();
                    }
                    continue;
                }
                picker::Reply::ManualMailSync { source, status } => {
                    let source = match source {
                        picker::CloudSource::Google => IndexSource::Gmail,
                        picker::CloudSource::Microsoft => IndexSource::MicrosoftMail,
                    };
                    self.finish_manual_sync(source, status);
                    self.refresh_visible_information();
                    continue;
                }
                picker::Reply::StorageInfo { window, info } => {
                    if let Some(panel) = self
                        .settings
                        .as_ref()
                        .filter(|panel| panel.window.0 as isize == *window)
                    {
                        panel.storage_info(info);
                    }
                    continue;
                }
                picker::Reply::CloudStatus {
                    source,
                    status,
                    busy,
                    index_changed,
                } => {
                    if let Some(panel) = self.settings.as_ref() {
                        panel.mail_status(*source, status, *busy);
                    }
                    match source {
                        picker::CloudSource::Google => {
                            self.gmail_status = Some((status.clone(), *busy))
                        }
                        picker::CloudSource::Microsoft => {
                            self.microsoft_status = Some((status.clone(), *busy))
                        }
                    }
                    self.update_sync_buttons();
                    if *index_changed {
                        self.refresh_visible_information();
                    }
                    continue;
                }
                picker::Reply::MailApps(apps) => {
                    if let Some(panel) = self.settings.as_mut() {
                        match apps {
                            Ok(apps) => {
                                let selected = panel.selected_mail_app();
                                panel.set_mail_apps(apps, selected.as_ref());
                                panel.cloud_status(
                                    &self.picker_worker.cloud_folders.snapshot(),
                                    &self.cloud_status,
                                    self.cloud_busy,
                                );
                            }
                            Err(_) => panel.status("Windows could not list installed apps."),
                        }
                    }
                    continue;
                }
                picker::Reply::IndexProgress {
                    id,
                    done,
                    total,
                    indexed,
                } => {
                    if let Some(setup) = self.outlook_setup.as_mut().filter(|setup| setup.id == *id)
                    {
                        setup.status =
                            format!("Indexing Outlook… {done} of {total} accounts processed");
                        setup.count = format!("{indexed} emails scanned this run.");
                        self.show_outlook_setup();
                    }
                    continue;
                }
                picker::Reply::IndexResult { id, result } => {
                    if let Some(setup) = self.outlook_setup.as_mut().filter(|setup| setup.id == *id)
                    {
                        setup.busy = false;
                        match result {
                            Ok(None) => {
                                setup.status =
                                    "Auto-sync waiting for classic Outlook to open.".into();
                            }
                            Ok(Some(index)) => {
                                if index.total == 0 {
                                    setup.count = "Local index cleared.".into();
                                    setup.accounts.clear();
                                } else {
                                    setup.status = if index.unavailable == 0
                                        && index.skipped_folders == 0
                                    {
                                        format!(
                                            "Auto-sync on · {} folders checked · {} updated · {} removed",
                                            index.folders, index.changed, index.removed
                                        )
                                    } else {
                                        format!(
                                            "{} folders checked · {} skipped · {} accounts unavailable",
                                            index.folders, index.skipped_folders, index.unavailable
                                        )
                                    };
                                    let scope = match self.config.outlook_scope() {
                                        config::OutlookScope::Inbox => "Inbox folders only",
                                        config::OutlookScope::InboxTree => {
                                            "including Inbox subfolders"
                                        }
                                        config::OutlookScope::Account => {
                                            "all mail folders in selected accounts"
                                        }
                                    };
                                    setup.count =
                                        format!("{} indexed emails · {scope}", index.count);
                                    setup.accounts = index.accounts.clone();
                                }
                            }
                            Err(error) => {
                                setup.status = if !self.config.outlook_search
                                    || self.config.outlook_inboxes.is_empty()
                                {
                                    "Could not clear Indexer’s local Outlook index.".into()
                                } else {
                                    "Could not refresh Indexer’s local Outlook index.".into()
                                };
                                setup.count = error.clone();
                            }
                        }
                        self.show_outlook_setup();
                        let message = match result {
                            Ok(Some(index))
                                if index.unavailable == 0 && index.skipped_folders == 0 =>
                            {
                                "Classic Outlook synced."
                            }
                            Ok(Some(_)) => {
                                "Outlook sync finished. Some accounts or folders were unavailable."
                            }
                            Ok(None) => "Classic Outlook is unavailable.",
                            Err(error) => error,
                        };
                        self.finish_manual_sync(IndexSource::Outlook, message);
                    }
                    if matches!(result, Ok(Some(_))) {
                        self.refresh_visible_information();
                    }
                    continue;
                }
                picker::Reply::IndexCount { id, count } => {
                    if let Some(setup) = self.outlook_setup.as_mut().filter(|setup| setup.id == *id)
                    {
                        setup.count = match count {
                            Ok(accounts) => {
                                setup.accounts = accounts.clone();
                                let total: u64 = accounts.iter().map(|(_, count)| count).sum();
                                format!("{total} emails in Indexer’s local index.")
                            }
                            Err(_) => "Could not read the saved local index.".into(),
                        };
                        self.show_outlook_setup();
                    }
                    continue;
                }
                _ => {}
            }
            if let picker::Reply::MailOpenFailed = reply {
                self.notice("Could not open this email. It may have moved or been deleted.");
                continue;
            }
            if let picker::Reply::Inboxes { id, names } = reply {
                if let Some((pending, window)) = self.outlook_discovery
                    && pending == id
                {
                    self.outlook_discovery = None;
                    if let Some(panel) = self
                        .settings
                        .as_ref()
                        .filter(|panel| panel.window == window && IsWindow(Some(window)).as_bool())
                    {
                        panel.status("Enter the account names to search, then save.");
                        let text = match names {
                            Ok(names) if names.is_empty() => "No inboxes are available in the active Outlook profile.".into(),
                            Ok(names) => names.join("\n"),
                            Err(_) => "Classic Outlook could not list inboxes. Open your Outlook profile and try again.".into(),
                        };
                        queue_modal(
                            self.window,
                            Modal::Notice {
                                owner: window,
                                title: w!("Classic Outlook inboxes"),
                                text,
                                style: MB_OK | MB_ICONINFORMATION,
                            },
                        );
                    }
                }
                continue;
            }
            let Some(picker) = self.picker.as_mut() else {
                continue;
            };
            match reply {
                picker::Reply::Messages { id, matches } if picker.pending == id => match matches {
                    Ok(results) => {
                        let count = results.messages.len();
                        let suffix = if results.capped { "+" } else { "" };
                        let mut status = if count == 0 {
                            "No matching messages in the local index.".to_owned()
                        } else {
                            format!("{count}{suffix} messages     ↑↓ Select     Enter Open")
                        };
                        for source in results.unavailable {
                            status.push_str(&format!("     ·     {} unavailable", source.label()));
                        }
                        picker.show(
                            results
                                .messages
                                .into_iter()
                                .map(picker::Entry::Message)
                                .collect(),
                            &status,
                        );
                    }
                    Err(error) => picker.show(Vec::new(), &error),
                },
                picker::Reply::Search { id, matches, apps } if picker.pending == id => {
                    picker.show_search(Some(matches), apps)
                }
                picker::Reply::Mail { id, matches } if picker.pending == id => {
                    picker.show_mail(matches);
                    picker.refresh_mail_preview(&self.picker_worker, &mut self.serial);
                }
                picker::Reply::LocalMail {
                    id,
                    matches,
                    outlook,
                    cloud_error,
                } if picker.pending == id => {
                    picker.show_local_mail(matches, outlook, cloud_error);
                    picker.refresh_mail_preview(&self.picker_worker, &mut self.serial);
                }
                picker::Reply::MailPreview { id, preview }
                    if picker
                        .mail_preview
                        .as_ref()
                        .is_some_and(|(active, _)| *active == id) =>
                {
                    if let Some(preview) = preview {
                        picker.panel.set_mail_preview(&preview);
                    } else {
                        picker
                            .panel
                            .set_preview_text("Could not preview this message.");
                    }
                }
                picker::Reply::Apps { id, apps } if picker.pending == id => match apps {
                    Ok(apps) => {
                        picker.apps = Some(apps);
                        picker.filter_apps();
                    }
                    Err(_) => picker.panel.set_status(
                        "Windows could not list installed apps. Use Browse to pick a file.",
                    ),
                },
                _ => {}
            }
        }
    }

    unsafe fn choose_picker(&mut self, window: HWND, open_folder: bool) {
        let Some(picker) = self
            .picker
            .as_ref()
            .filter(|picker| picker.panel.window == window)
        else {
            return;
        };
        if picker.panel.query() != picker.query {
            return;
        }
        let Some(entry) = picker
            .panel
            .selected()
            .and_then(|row| picker.visible.get(row))
            .cloned()
        else {
            return;
        };
        if open_folder {
            let path = match entry {
                picker::Entry::File(file) => Some(file.path),
                picker::Entry::App(app) => apps::complete_installed(app).executable.map(Into::into),
                picker::Entry::Mail(_)
                | picker::Entry::Message(_)
                | picker::Entry::Calculation(_)
                | picker::Entry::WebSearch(_) => return,
            };
            if let Some(folder) = path.as_deref().and_then(std::path::Path::parent) {
                if folder.is_dir() && apps::shell_open(window, &folder.to_string_lossy()) {
                    self.close_picker();
                } else {
                    picker
                        .panel
                        .set_status("Could not open the containing folder.");
                }
            } else {
                picker
                    .panel
                    .set_status("No containing folder is available for this result.");
            }
            return;
        }
        match (picker.mode, entry) {
            (picker::Mode::Search, picker::Entry::WebSearch(query)) => {
                match apps::search_browser(window, picker.anchor, &query) {
                    Ok(apps::BrowserSearch::Sent) => self.close_picker(),
                    Ok(apps::BrowserSearch::Starting(executable)) => {
                        self.close_picker();
                        if SetTimer(Some(self.window), BROWSER_SEARCH_TIMER, 125, None) == 0 {
                            self.notice("Could not wait for the default browser to open.");
                        } else {
                            self.pending_browser_search = Some(PendingBrowserSearch {
                                executable,
                                query,
                                deadline: Instant::now() + Duration::from_secs(15),
                                ready: None,
                            });
                        }
                    }
                    Err(error) => picker.panel.set_status(error),
                }
            }
            (picker::Mode::Search, picker::Entry::Calculation(result)) => {
                if copy_calculation(window, &result).is_ok() {
                    self.close_picker();
                } else {
                    picker
                        .panel
                        .set_status("Could not copy the result. Press Enter to retry.");
                }
            }
            (picker::Mode::Search, picker::Entry::Mail(message)) => {
                self.close_picker();
                self.picker_worker
                    .send_outlook(picker::OutlookRequest::Open {
                        message,
                        preferred: self.config.preferred_mail_app.clone(),
                    });
            }
            (picker::Mode::Search, picker::Entry::Message(message)) => {
                let opened = message
                    .url()
                    .is_some_and(|url| apps::shell_open(window, url));
                self.close_picker();
                if !opened {
                    self.notice("Could not open this message.");
                }
            }
            (picker::Mode::Search, picker::Entry::File(file)) => {
                let path = file.path;
                let opened = path.is_file() && apps::shell_open(window, &path.to_string_lossy());
                self.close_picker();
                if !opened {
                    self.notice("Could not open this file. It may have moved or its app may be unavailable.");
                }
            }
            (picker::Mode::Search, picker::Entry::App(app)) => {
                let shortcut = config::AppShortcut::Installed(apps::complete_installed(app));
                let opened =
                    if let Some(target) = apps::find_shortcut(&shortcut, GetForegroundWindow()) {
                        if IsIconic(target).as_bool() {
                            let _ = ShowWindowAsync(target, SW_RESTORE);
                        }
                        SetForegroundWindow(target).as_bool()
                    } else {
                        apps::launch(window, &shortcut)
                    };
                self.close_picker();
                if !opened {
                    self.notice("Windows could not open or switch to this app.");
                }
            }
            (picker::Mode::Apps { parent, digit }, picker::Entry::App(app)) => {
                let app = apps::complete_installed(app);
                self.close_picker();
                if let Some(panel) = self
                    .shortcuts_panel
                    .as_mut()
                    .filter(|panel| panel.window == parent && IsWindow(Some(parent)).as_bool())
                {
                    panel.assign(digit, app);
                    let _ = SetForegroundWindow(parent);
                }
            }
            _ => {}
        }
    }

    unsafe fn cancel_browser_search(&mut self) {
        if self.pending_browser_search.take().is_some() {
            let _ = KillTimer(Some(self.window), BROWSER_SEARCH_TIMER);
        }
    }

    unsafe fn finish_browser_search(&mut self) {
        let Some(pending) = self.pending_browser_search.as_mut() else {
            return;
        };
        let now = Instant::now();
        if now >= pending.deadline {
            self.cancel_browser_search();
            self.notice("The default browser did not get focus in time for web search.");
            return;
        }
        let window = GetForegroundWindow();
        if !apps::browser_is_ready(window, &pending.executable) {
            pending.ready = None;
            return;
        }
        match pending.ready {
            Some((ready, since)) if ready == window => {
                if now.duration_since(since) < Duration::from_millis(250) {
                    return;
                }
            }
            _ => {
                pending.ready = Some((window, now));
                return;
            }
        }
        let pending = self.pending_browser_search.take().unwrap();
        let _ = KillTimer(Some(self.window), BROWSER_SEARCH_TIMER);
        if let Err(error) = apps::send_browser_search(window, &pending.query) {
            self.notice(error);
        }
    }

    unsafe fn cancel_picker(&mut self, window: HWND) {
        let Some(mode) = self
            .picker
            .as_ref()
            .filter(|picker| picker.panel.window == window)
            .map(|picker| picker.mode)
        else {
            return;
        };
        self.close_picker();
        if let picker::Mode::Apps { parent, .. } = mode {
            let _ = SetForegroundWindow(parent);
        }
    }

    fn close_picker(&mut self) {
        PICKER_WATCH.with(|watch| watch.set(None));
        if let Some(hook) = self.picker_mouse.take() {
            unsafe {
                let _ = UnhookWindowsHookEx(hook);
            }
        }
        self.picker_worker.cancel();
        self.picker_worker.cancel_preview();
        self.picker.take();
    }

    unsafe fn dismiss_inactive_picker(&mut self, window: HWND) {
        if FILTER_MODAL.get() == Some(window) {
            return;
        }
        let foreground = GetForegroundWindow();
        if foreground != window
            && !self.picker.as_ref().is_some_and(|picker| {
                picker.panel.window == window && picker.panel.preview_window() == foreground
            })
        {
            self.dismiss_clicked_picker(window);
        }
    }

    fn dismiss_clicked_picker(&mut self, window: HWND) {
        if self
            .picker
            .as_ref()
            .is_some_and(|picker| picker.panel.window == window)
        {
            self.close_picker();
        }
    }

    unsafe fn probe_app_keys(&self, config: &Config) -> std::result::Result<(), String> {
        let mut bindings: Vec<_> = config
            .app_bindings()?
            .into_iter()
            .zip([&config.previous_app, &config.next_app])
            .collect();
        let [last, back, forward] = config.navigation_bindings()?;
        for (binding, name) in [
            (last, &config.last_app),
            (back, &config.go_back),
            (forward, &config.go_forward),
        ] {
            if let Some(binding) = binding {
                bindings.push((binding, name));
            }
        }
        bindings.push((
            Hotkey {
                key: config.search_key()?,
                modifiers: HOT_KEY_MODIFIERS(0),
            },
            &config.file_search,
        ));
        for (binding, name) in bindings {
            if binding.key >= 256 {
                return Err(format!(
                    "{name} is unavailable in the current Windows keyboard layout."
                ));
            }
            RegisterHotKey(
                Some(self.window),
                PREVIOUS_APP,
                MOD_NOREPEAT | binding.modifiers,
                binding.key,
            )
            .map_err(|_| format!("{name} is already reserved by another shortcut."))?;
            let _ = UnregisterHotKey(Some(self.window), PREVIOUS_APP);
        }
        Ok(())
    }

    unsafe fn register_mode_keys(&mut self, target: HWND) {
        let layout = keyboard_layout(target);
        let Ok([previous, next]) = self.config.app_bindings_for(layout) else {
            return;
        };
        let plain = HOT_KEY_MODIFIERS(0);
        let mut bindings = vec![
            (PREVIOUS_APP, previous.key, previous.modifiers),
            (NEXT_APP, next.key, next.modifiers),
        ];
        if let Ok(key) = self.config.search_key() {
            bindings.push((SEARCH_KEY, key, plain));
        }
        if let Ok([last, back, forward]) = self.config.navigation_bindings_for(layout) {
            for (id, binding) in [
                (LAST_APP_KEY, last),
                (GO_BACK_KEY, back),
                (GO_FORWARD_KEY, forward),
            ] {
                if let Some(binding) = binding {
                    bindings.push((id, binding.key, binding.modifiers));
                }
            }
        }
        if let Some((key, modifiers)) = slash_key(target) {
            bindings.push((GRID_KEY, key, modifiers));
        }
        bindings.push((GRID_NUMPAD, u32::from(VK_DIVIDE.0), plain));
        for (digit, path) in self.config.app_shortcuts.iter().enumerate() {
            if !path.is_empty() {
                bindings.push((
                    FIRST_TOP_NUMBER + digit as i32,
                    u32::from(b'0') + digit as u32,
                    plain,
                ));
                bindings.push((
                    FIRST_NUMPAD_NUMBER + digit as i32,
                    u32::from(VK_NUMPAD0.0) + digit as u32,
                    plain,
                ));
            }
        }
        let mut failed = false;
        for (id, key, modifiers) in bindings {
            if key >= 256 {
                failed = true;
                continue;
            }
            if RegisterHotKey(Some(self.window), id, MOD_NOREPEAT | modifiers, key).is_ok() {
                self.mode_hotkeys.push(id);
                INPUT.with(|input| {
                    let mut input = input.borrow_mut();
                    input.registered[key as usize] |= 1 << (modifiers.0 & 7);
                    if id == SEARCH_KEY {
                        input.search_key = Some(key as usize);
                    }
                });
            } else {
                failed = true;
            }
        }
        if failed {
            self.notice("Another app already registered one of your navigation shortcuts.");
        }
    }

    unsafe fn unregister_mode_keys(&mut self) {
        INPUT.with(|input| {
            let mut input = input.borrow_mut();
            input.registered.fill(0);
            input.search_key = None;
            input.opening_search = false;
            input.typeahead.clear();
        });
        for id in self.mode_hotkeys.drain(..) {
            let _ = UnregisterHotKey(Some(self.window), id);
        }
    }

    unsafe fn mode_hotkey(&mut self, id: i32) {
        let Some(session) = self.session.as_ref() else {
            return;
        };
        let foreground = GetForegroundWindow();
        if session.switching.is_none() && session.target != foreground {
            self.dismiss();
            return;
        }
        if matches!(id, PREVIOUS_APP | NEXT_APP) {
            self.cycle_app(id == NEXT_APP);
            return;
        }
        if id == LAST_APP_KEY {
            if let Some(target) = self
                .last_app
                .filter(|window| IsWindow(Some(*window)).as_bool())
            {
                self.switch_to(target);
            } else {
                self.notice("No previous app is available.");
            }
            return;
        }
        if matches!(id, GO_BACK_KEY | GO_FORWARD_KEY) {
            let command = if id == GO_BACK_KEY {
                APPCOMMAND_BROWSER_BACKWARD
            } else {
                APPCOMMAND_BROWSER_FORWARD
            };
            let mut result = 0usize;
            let sent = SendMessageTimeoutW(
                session.target,
                WM_APPCOMMAND,
                WPARAM(session.target.0 as usize),
                LPARAM((command.0 as isize) << 16),
                SMTO_ABORTIFHUNG,
                200,
                Some(&mut result),
            );
            if sent.0 == 0 || result == 0 {
                self.notice("This app did not accept the navigation command.");
            } else {
                self.refresh_after_input(
                    Duration::from_millis(220),
                    "Reading this view…    Esc close",
                );
            }
            return;
        }
        if id == SEARCH_KEY {
            let strokes = INPUT.with(|input| std::mem::take(&mut input.borrow_mut().typeahead));
            let layout = keyboard_layout(foreground);
            self.open_picker(picker::Mode::Search, foreground);
            for stroke in strokes {
                let Some(picker) = self.picker.as_ref() else {
                    break;
                };
                if stroke.key == VK_ESCAPE.0 as usize && !stroke.alt_gr {
                    self.close_picker();
                    break;
                }
                stroke.replay(&picker.panel, layout);
            }
            return;
        }
        if matches!(id, GRID_KEY | GRID_NUMPAD) {
            self.toggle_grid();
            return;
        }
        let digit = if id >= FIRST_NUMPAD_NUMBER {
            id - FIRST_NUMPAD_NUMBER
        } else {
            id - FIRST_TOP_NUMBER
        };
        let Some(shortcut) = self
            .config
            .app_shortcuts
            .get(digit as usize)
            .filter(|path| !path.is_empty())
            .cloned()
        else {
            return;
        };
        if let Some(target) = apps::find_shortcut(&shortcut, foreground) {
            self.switch_to(target);
        } else {
            self.dismiss();
            if !apps::launch(self.window, &shortcut) {
                self.notice(&format!(
                    "Could not open shortcut {digit}. Check its assignment in Settings."
                ));
            }
        }
    }

    unsafe fn toggle_grid(&mut self) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        if session.action.is_some() || session.switching.is_some() {
            return;
        }

        session.prefix.clear();
        session.double_click = false;
        if session.grid.take().is_none() {
            session.grid = Some(overlay::Grid::new(
                session.bounds,
                &self.config.alphabet,
                session.dpi,
            ));
        }
        self.render();
    }

    fn read_taskbar(&mut self) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        if !matches!(&session.taskbar, TaskbarOrder::Unread) {
            return;
        }
        self.serial += 1;
        let id = self.serial;
        session.taskbar = if self.taskbar.requests.send(id).is_ok() {
            TaskbarOrder::Reading {
                id,
                deadline: Instant::now() + TASKBAR_WAIT,
                steps: 0,
            }
        } else {
            TaskbarOrder::Ready(Vec::new())
        };
    }

    unsafe fn drain_taskbar(&mut self) {
        while let Ok(layout) = self.taskbar.replies.try_recv() {
            if self.session.as_ref().is_some_and(|session| {
                matches!(&session.taskbar, TaskbarOrder::Reading { id, .. } if *id == layout.request)
            }) {
                self.finish_taskbar(layout.slots);
            }
        }
    }

    unsafe fn finish_taskbar(&mut self, slots: Vec<taskbar::Slot>) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        let TaskbarOrder::Reading { steps, .. } =
            std::mem::replace(&mut session.taskbar, TaskbarOrder::Ready(slots))
        else {
            return;
        };
        if steps != 0 {
            self.step_apps(steps);
        }
    }

    unsafe fn cycle_app(&mut self, forward: bool) {
        self.read_taskbar();
        let Some(session) = self.session.as_mut() else {
            return;
        };
        let step = if forward { 1 } else { -1 };
        if let TaskbarOrder::Reading {
            deadline, steps, ..
        } = &mut session.taskbar
        {
            *steps = steps.saturating_add(step);
            if Instant::now() >= *deadline {
                self.finish_taskbar(Vec::new());
            }
            return;
        }
        self.step_apps(step);
    }

    unsafe fn step_apps(&mut self, steps: i32) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        let current = session
            .switching
            .map(|(target, _)| target)
            .unwrap_or(session.target);
        apps::update_order(&mut session.apps, apps::running(current));
        if let TaskbarOrder::Ready(slots) = &session.taskbar {
            apps::follow_taskbar(&mut session.apps, slots);
        }
        let count = session.apps.len();
        if count == 0 {
            return;
        }
        let position = session.apps.iter().position(|app| app.window == current);
        let offset = match position {
            Some(index) => index as i64 + i64::from(steps),
            None if steps > 0 => i64::from(steps) - 1,
            None => i64::from(steps),
        };
        let next = offset.rem_euclid(count as i64) as usize;
        let target = session.apps[next].window;
        self.switch_to(target);
    }

    unsafe fn switch_to(&mut self, target: HWND) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        if target == session.target && session.switching.is_none() {
            return;
        }
        self.action_ticket.store(0, Ordering::Release);
        if let TaskbarOrder::Reading { steps, .. } = &mut session.taskbar {
            *steps = 0;
        }
        session.switching = Some((target, Instant::now() + Duration::from_millis(850)));
        session.pending = None;
        session.action = None;

        session.hints.clear();
        session.geometry.clear();
        session.prefix.clear();
        session.double_click = false;
        session.grid = None;
        let _ = ShowWindow(self.overlay, SW_HIDE);
        let _ = ShowWindow(self.status_overlay, SW_HIDE);
        if IsIconic(target).as_bool() {
            let _ = ShowWindowAsync(target, SW_RESTORE);
        }
        let _ = SetForegroundWindow(target);
        self.finish_switch(Instant::now());
    }

    unsafe fn finish_switch(&mut self, now: Instant) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        let Some((target, deadline)) = session.switching else {
            return;
        };
        let foreground = GetForegroundWindow();
        if foreground == target
            && !IsIconic(target).as_bool()
            && let Some(area) = bounds(target)
        {
            if target != session.target {
                self.last_app = Some(session.target);
            }
            self.reload_view(target, area);
            return;
        }
        if now >= deadline || !IsWindow(Some(target)).as_bool() {
            self.dismiss();
            self.notice("Windows could not bring that app forward.");
        } else if !foreground.is_invalid() && foreground != target && foreground != session.target {
            self.dismiss();
        }
    }

    unsafe fn reload_view(&mut self, target: HWND, area: RECT) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        let next_layout = keyboard_layout(target);
        let layout_changed = session.keyboard_layout != next_layout;
        self.action_ticket.store(0, Ordering::Release);
        session.target = target;
        session.bounds = area;
        session.dpi = GetDpiForWindow(target).max(96);
        session.keyboard_layout = next_layout;
        session.switching = None;
        session.current = 0;
        session.pending = None;
        session.action = None;

        session.hints.clear();
        session.geometry.clear();
        session.prefix.clear();
        session.double_click = false;
        session.grid = None;
        session.status = "Reading this view…    Esc  close".into();
        if layout_changed {
            self.unregister_mode_keys();
            self.register_mode_keys(target);
        }
        self.render();
        self.request_scan();
    }

    fn tray_data(&self) -> NOTIFYICONDATAW {
        let mut info = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.window,
            uID: 1,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: TRAY,
            hIcon: self.icon,
            ..Default::default()
        };
        let tip = if self.hotkey.is_some() {
            format!("Indexer • {}", self.config.activate)
        } else {
            "Indexer • choose an activation shortcut".to_owned()
        };
        copy_text(&mut info.szTip, &tip);
        info
    }

    unsafe fn update_tray(&self, command: NOTIFY_ICON_MESSAGE) {
        let _ = Shell_NotifyIconW(command, &self.tray_data());
    }

    unsafe fn notice(&self, text: &str) {
        let mut info = self.tray_data();
        info.uFlags = NIF_INFO;
        info.dwInfoFlags = NIIF_INFO;
        copy_text(&mut info.szInfoTitle, "Indexer");
        copy_text(&mut info.szInfo, text);
        let _ = Shell_NotifyIconW(NIM_MODIFY, &info);
    }

    unsafe fn shutdown(&mut self) {
        self.dismiss();
        self.close_picker();
        self.cancel_browser_search();
        if let Some(hook) = self.hook.take() {
            let _ = UnhookWindowsHookEx(hook);
        }
        if let Some((id, _)) = self.hotkey.take() {
            let _ = UnregisterHotKey(Some(self.window), id);
        }
        if let Some((id, _)) = self.direct_search.take() {
            let _ = UnregisterHotKey(Some(self.window), id);
        }
        self.update_tray(NIM_DELETE);
        let _ = KillTimer(Some(self.window), TIMER);
        PostQuitMessage(0);
    }
}

unsafe fn copy_calculation(window: HWND, value: &str) -> Result<()> {
    let text = wide(value);
    OpenClipboard(Some(window))?;
    let result = (|| {
        let memory = GlobalAlloc(GMEM_MOVEABLE, text.len() * size_of::<u16>())?;
        let write = (|| {
            let target = GlobalLock(memory).cast::<u16>();
            if target.is_null() {
                return Err(windows::core::Error::from_thread());
            }
            std::ptr::copy_nonoverlapping(text.as_ptr(), target, text.len());
            let _ = GlobalUnlock(memory);
            EmptyClipboard()?;
            SetClipboardData(u32::from(CF_UNICODETEXT.0), Some(HANDLE(memory.0)))?;
            Ok(())
        })();
        if write.is_err() {
            let _ = GlobalFree(Some(memory));
        }
        write
    })();
    let _ = CloseClipboard();
    result
}

unsafe fn bounds(window: HWND) -> Option<RECT> {
    let mut rect = RECT::default();
    if DwmGetWindowAttribute(
        window,
        DWMWA_EXTENDED_FRAME_BOUNDS,
        (&mut rect as *mut RECT).cast(),
        size_of::<RECT>() as u32,
    )
    .is_err()
    {
        GetWindowRect(window, &mut rect).ok()?;
    }
    let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
    let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
    let desktop = RECT {
        left: x,
        top: y,
        right: x + GetSystemMetrics(SM_CXVIRTUALSCREEN),
        bottom: y + GetSystemMetrics(SM_CYVIRTUALSCREEN),
    };
    scan::intersect(rect, desktop)
}

#[derive(Clone, Copy)]
enum MouseClick {
    Single,
    Double,
}

unsafe fn click_point(window: HWND, point: POINT, click: MouseClick) -> bool {
    if GetForegroundWindow() != window || bounds(window).is_none_or(|area| !point_in(area, point)) {
        return false;
    }
    if !point_targets_window(window, point) {
        return false;
    }
    if SetCursorPos(point.x, point.y).is_err() || GetForegroundWindow() != window {
        return false;
    }
    let inputs = [
        MOUSEEVENTF_LEFTDOWN,
        MOUSEEVENTF_LEFTUP,
        MOUSEEVENTF_LEFTDOWN,
        MOUSEEVENTF_LEFTUP,
    ]
    .map(|flags| INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dwFlags: flags,
                ..Default::default()
            },
        },
    });
    let inputs = match click {
        MouseClick::Single => &inputs[..2],
        MouseClick::Double => &inputs[..],
    };
    SendInput(inputs, size_of::<INPUT>() as i32) == inputs.len() as u32
}

fn point_in(area: RECT, point: POINT) -> bool {
    (area.left..area.right).contains(&point.x) && (area.top..area.bottom).contains(&point.y)
}

unsafe fn point_targets_window(window: HWND, point: POINT) -> bool {
    let hit = WindowFromPoint(point);
    if hit.is_invalid() {
        return false;
    }
    let owner = GetAncestor(window, GA_ROOTOWNER);
    GetAncestor(hit, GA_ROOT) == window
        || (!owner.is_invalid() && GetAncestor(hit, GA_ROOTOWNER) == owner)
}

unsafe fn keyboard_layout(window: HWND) -> HKL {
    GetKeyboardLayout(GetWindowThreadProcessId(window, None))
}

fn shortcut_legend(shortcuts: &[config::AppShortcut; 10], width: i32, dpi: u32) -> String {
    let char_width = (8 * dpi as i32 / 96).max(1);
    let limit = ((width - 24 * dpi as i32 / 96) / char_width).max(12) as usize;
    let mut lines = Vec::new();
    let mut current = String::new();
    for (digit, shortcut) in shortcuts.iter().enumerate() {
        if shortcut.is_empty() {
            continue;
        }
        let name = match shortcut {
            config::AppShortcut::Website { .. } => "Link".to_owned(),
            config::AppShortcut::Installed(app) => app.name.clone(),
            config::AppShortcut::Path(path) => std::path::Path::new(path)
                .file_stem()
                .and_then(|name| name.to_str())
                .unwrap_or(path)
                .to_owned(),
        };
        let name: String = name.chars().filter(|c| !c.is_control()).collect();
        let entry = format!("{digit} {name}");
        if !current.is_empty() && current.chars().count() + 4 + entry.chars().count() > limit {
            lines.push(std::mem::take(&mut current));
        }
        if !current.is_empty() {
            current.push_str("    ");
        }
        current.push_str(&entry);
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines.join("\n")
}

impl SearchStroke {
    unsafe fn replay(&self, editor: &picker_ui::PickerPanel, layout: HKL) {
        if self.edit_command {
            editor.replay_edit_command(self.key as u8);
            return;
        }
        if self.key == VK_BACK.0 as usize && !self.alt_gr {
            editor.type_units(&[8]);
            return;
        }
        let mut state = [0u8; 256];
        state[self.key] = 128;
        if self.shift {
            state[VK_SHIFT.0 as usize] = 128;
        }
        if self.caps {
            state[VK_CAPITAL.0 as usize] = 1;
        }
        if self.alt_gr {
            for key in [VK_MENU, VK_RMENU, VK_CONTROL] {
                state[key.0 as usize] = 128;
            }
        }
        let mut text = [0u16; 8];
        let count = ToUnicodeEx(
            self.key as u32,
            self.scan,
            &state,
            &mut text,
            0,
            Some(layout),
        );
        if count > 0 {
            editor.type_units(&text[..(count as usize).min(text.len())]);
        }
    }
}

unsafe fn slash_key(window: HWND) -> Option<(u32, HOT_KEY_MODIFIERS)> {
    let key = VkKeyScanExW(u16::from(b'/'), keyboard_layout(window));
    if key < 0 {
        return None;
    }
    let flags = (key as u16 >> 8) as u8;
    if flags & !7 != 0 {
        return None;
    }
    let mut modifiers = HOT_KEY_MODIFIERS(0);
    for (flag, modifier) in [(1, MOD_SHIFT), (2, MOD_CONTROL), (4, MOD_ALT)] {
        if flags & flag != 0 {
            modifiers |= modifier;
        }
    }
    Some((u32::from(key as u8), modifiers))
}

fn copy_text<const N: usize>(destination: &mut [u16; N], text: &str) {
    for (slot, value) in destination.iter_mut().take(N - 1).zip(text.encode_utf16()) {
        *slot = value;
    }
}

unsafe fn message(window: HWND, text: &str) {
    MessageBoxW(
        Some(window),
        PCWSTR(wide(text).as_ptr()),
        w!("Indexer"),
        MB_ICONWARNING | MB_OK,
    );
}

#[cfg(test)]
mod shortcut_legend_tests {
    use super::*;

    #[test]
    fn displays_assigned_app_names_and_links_and_wraps() {
        let mut shortcuts: [config::AppShortcut; 10] = Default::default();
        shortcuts[1] = config::AppShortcut::Path(r"C:\Apps\Outlook.exe".into());
        shortcuts[2] = config::AppShortcut::Website {
            url: "https://example.test".into(),
        };
        shortcuts[3] = config::AppShortcut::Installed(config::InstalledApp {
            name: "Brave".into(),
            id: "Brave".into(),
            executable: None,
        });
        let legend = shortcut_legend(&shortcuts, 180, 96);
        assert!(legend.contains("1 Outlook"));
        assert!(legend.contains("2 Link"));
        assert!(legend.contains("3 Brave"));
        assert!(legend.contains('\n'));
        assert!(!legend.contains("example.test"));
    }
}
