use crate::ui::window_dpi;
use crate::{
    FILE_INDEX_INFO, GMAIL_CONNECT, GMAIL_DISCONNECT, MICROSOFT_CONNECT, MICROSOFT_DISCONNECT,
    OPEN_SHORTCUTS, OUTLOOK_INBOXES, PROFILE_EXPORT, PROFILE_IMPORT, SAVE_SETTINGS, apps,
    cloud_folders::{self, FolderPreference, Provider},
    config::{AppShortcut, Appearance, Config, InstalledApp, Theme, hex_color},
    overlay::{set_text, wide},
    storage_info::{IndexSource, SyncStatus},
};
use std::{cell::RefCell, mem::size_of, os::windows::ffi::OsStringExt, path::PathBuf};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::Com::{CLSCTX_INPROC_SERVER, CoCreateGuid, CoCreateInstance, CoTaskMemFree},
        UI::{
            Controls::{
                DRAWITEMSTRUCT, Dialogs::*, EM_SETCUEBANNER, InitCommonControls, ODS_FOCUS,
                SetScrollInfo,
            },
            HiDpi::AdjustWindowRectExForDpi,
            Input::KeyboardAndMouse::{EnableWindow, SetFocus},
            Shell::{
                DefSubclassProc, FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR, FOS_PATHMUSTEXIST,
                FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH,
                SetWindowSubclass,
            },
            WindowsAndMessaging::*,
        },
    },
    core::{PCWSTR, PWSTR, Result, w},
};

use crate::ui::{
    ButtonStyle, CAPTION_EX, CLOSE, EDIT_FRAME_FIRST, HELP, Layout, SETTINGS_FONTS, STATUS,
    TextStyle, WindowLayout, checked, draw_edit_frame, palette, post_owner, read_text,
    register_window, rescale, set_caption_theme, set_check, window_message,
};
const CLASS: PCWSTR = w!("Keyhint.Settings.081e7718");
const SAVE: usize = 1;
const DEFAULTS: usize = 3;
const SHORTCUTS: usize = 4;
const ACTIVATE: usize = 10;
const REFRESH: usize = 11;
const ALPHABET: usize = 12;
const PREVIOUS: usize = 15;
const NEXT: usize = 16;
const MENUS: usize = 17;
const WINDOW_BUTTONS: usize = 18;
const FILE_SEARCH: usize = 19;
const DIRECT_SEARCH: usize = 20;
const BUTTON_COLOR: usize = 21;
const HINT_BACKGROUND: usize = 22;
const HINT_TEXT: usize = 23;
const COLOR_FIELDS: [(usize, &str); 3] = [
    (BUTTON_COLOR, "Button color"),
    (HINT_BACKGROUND, "Hint background"),
    (HINT_TEXT, "Hint text color"),
];
const COLOR_SCHEMES: [[u32; 3]; 9] = [
    [0xFF6A28, 0x00D2FF, 0x0F1420],
    [0x83C9DE, 0xC9EDF5, 0x173D4A],
    [0xA8BEF5, 0xDBE5FF, 0x263967],
    [0xC2B2ED, 0xEAE0FA, 0x3E2C60],
    [0xE3A9CB, 0xF9DCEC, 0x5E2947],
    [0xECAFA3, 0xFBE0DB, 0x592E29],
    [0xEEBA8F, 0xFCE7D2, 0x5C3721],
    [0xE0CB86, 0xF8EEBD, 0x4C3D19],
    [0xADCF96, 0xE1EFD2, 0x304624],
];
const HINT_SIZE: usize = 24;
const DIM_PERCENT: usize = 25;
const RECENT_DAYS: usize = 26;
const IMPORT_YAML: usize = 27;
const EXPORT_YAML: usize = 28;
const DOUBLE_CLICK: usize = 32;
const PRESET_QWERTY: usize = 33;
const PRESET_AZERTY: usize = 34;
const PRESET_QWERTZ: usize = 35;
const PRESET_PREVIEW: usize = 36;
const GO_BACK: usize = 37;
const GO_FORWARD: usize = 38;
const LAST_APP: usize = 39;
const OUTLOOK_SEARCH: usize = 42;
const INBOX_NAMES: usize = 43;
const LIST_INBOXES: usize = 44;
const LIGHT_THEME: usize = 46;
const NAV_FIRST: usize = 50;
const COLOR_SWATCH_FIRST: usize = 60;
const COLOR_PREVIEW_FIRST: usize = 70;
const COLOR_TARGET: usize = 73;
const COLOR_MORE: usize = 74;
const RANDOM_COLORS: usize = 75;
const OUTLOOK_SETUP_STATUS: usize = 76;
const OUTLOOK_SETUP_COUNT: usize = 77;
const OUTLOOK_SUBFOLDERS: usize = 78;
const OUTLOOK_ALL_FOLDERS: usize = 79;
const OUTLOOK_ACCOUNT_COUNTS: usize = 80;
const GMAIL_STATUS: usize = 86;
const CONNECT_GMAIL: usize = 87;
const PREFERRED_MAIL_APP: usize = 89;
const DETECTED_MAIL_APPS: usize = 90;
const CONNECT_MICROSOFT: usize = 91;
const MICROSOFT_CLIENT: usize = 93;
const MICROSOFT_STATUS: usize = 94;
const EMAIL_ACCOUNTS: usize = 95;
const MICROSOFT_ACCOUNT: usize = 96;
const BACK_TO_EMAIL: usize = 97;
const SETTINGS_NAV_SCROLL: usize = 98;
const OPEN_CLOUD_FOLDERS: usize = 99;
const CLOUD_ENABLE: usize = 330;
const CLOUD_PATH: usize = 340;
const CLOUD_BROWSE: usize = 350;
const CLOUD_STATUS: usize = 360;
const INFO_COUNT: usize = 440;
const INFO_DISK_USE: usize = 450;
const INFO_REFRESH: usize = 380;
const INFO_STATUS: usize = 381;
const INFO_LAST_SYNC: usize = 382;
const INFO_SOURCE_SYNC: usize = 460;
const INFO_SYNC_NOW: usize = 470;
const INFO_SYNC_MESSAGE: usize = 392;
const OPEN_MESSAGING: usize = 417;
const MESSAGE_ENABLE: usize = 420;
const MESSAGE_CONNECT: usize = 424;
const MESSAGE_SYNC: usize = 426;
const MESSAGE_STATUS: usize = 428;
const MESSAGE_STORAGE: usize = 430;
const SYNC_MASK: &[u8; 64 * 64] = include_bytes!("../assets/sync-alpha.bin");
const SETTINGS_HEIGHT: i32 = 490;
const EMAIL_VIEW: usize = 397;
const EMAIL_TOP: i32 = 64;
const EMAIL_HEIGHT: i32 = 345;
const EMAIL_CONTENT_HEIGHT: i32 = 530 - EMAIL_TOP;
const GOOGLE_SIGN_IN: &str = "Sign in with Google";
const MICROSOFT_SIGN_IN: &str = "Sign in with Microsoft";
const GOOGLE_ACCOUNT_ICON: usize = 201;
const MICROSOFT_ACCOUNT_ICON: usize = 202;
const OUTLOOK_ACCOUNT_ICON: usize = 203;
const GOOGLE_ACTION_RECT: [i32; 4] = [492, 384, 205, 36];
const GOOGLE_STATUS_RECT: [i32; 4] = [188, 427, 509, 20];
const MICROSOFT_ACTION_RECT: [i32; 4] = [492, 459, 205, 36];
const MICROSOFT_STATUS_RECT: [i32; 4] = [188, 502, 509, 20];
const PAGE_STRIDE: usize = 1000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum SettingsPage {
    Keyboard = 1,
    Appearance,
    Search,
    Profiles,
    Layout,
    EmailAccounts,
    MicrosoftSetup,
    CloudFolders,
    Information,
    Messaging,
}

impl SettingsPage {
    const ALL: [(Self, &'static str); 9] = [
        (Self::Keyboard, "Keyboard"),
        (Self::Appearance, "Appearance"),
        (Self::Search, "Search"),
        (Self::EmailAccounts, "Email accounts"),
        (Self::CloudFolders, "Cloud folders"),
        (Self::Messaging, "Messaging"),
        (Self::Profiles, "Profiles"),
        (Self::Layout, "Key layout"),
        (Self::Information, "Information"),
    ];

    fn shows_index_storage(self) -> bool {
        matches!(self, Self::Information | Self::Messaging)
    }

    fn in_search(self) -> bool {
        matches!(
            self,
            Self::Search
                | Self::EmailAccounts
                | Self::MicrosoftSetup
                | Self::CloudFolders
                | Self::Messaging
        )
    }

    fn nested(self) -> bool {
        matches!(
            self,
            Self::EmailAccounts | Self::CloudFolders | Self::Messaging
        )
    }

    fn from_window_value(value: isize) -> Self {
        match value {
            value if value == Self::Appearance as isize => Self::Appearance,
            value if value == Self::Search as isize => Self::Search,
            value if value == Self::Profiles as isize => Self::Profiles,
            value if value == Self::Layout as isize => Self::Layout,
            value if value == Self::EmailAccounts as isize => Self::EmailAccounts,
            value if value == Self::MicrosoftSetup as isize => Self::MicrosoftSetup,
            value if value == Self::CloudFolders as isize => Self::CloudFolders,
            value if value == Self::Information as isize => Self::Information,
            value if value == Self::Messaging as isize => Self::Messaging,
            _ => Self::Keyboard,
        }
    }

    fn id(self, control: usize) -> usize {
        self as usize * PAGE_STRIDE + control
    }
}

thread_local! { static PROFILE_PATH: RefCell<Option<PathBuf>> = const { RefCell::new(None) }; }
pub fn take_profile_path() -> Option<PathBuf> {
    PROFILE_PATH.take()
}

pub struct Panel {
    pub window: HWND,
    activate: HWND,
    direct_search: HWND,
    refresh: HWND,
    double_click: HWND,
    search: HWND,
    alphabet: HWND,
    previous: HWND,
    next: HWND,
    go_back: HWND,
    go_forward: HWND,
    last_app: HWND,
    menus: HWND,
    window_buttons: HWND,
    appearance: [HWND; 5],
    light_theme: HWND,
    recent_days: HWND,
    outlook_search: HWND,
    outlook_inboxes: HWND,
    outlook_subfolders: HWND,
    outlook_all_folders: HWND,
    preferred_mail: HWND,
    pub(crate) mail_apps: Vec<InstalledApp>,
    microsoft_client: HWND,
    pub imported_shortcuts: Option<[AppShortcut; 10]>,
    status: HWND,
}

pub unsafe fn register(instance: HINSTANCE, icon: HICON) -> Result<()> {
    InitCommonControls();
    register_window(instance, icon, CLASS, Some(procedure))
}
impl Panel {
    pub unsafe fn open(
        instance: HINSTANCE,
        owner: HWND,
        config: &Config,
        warning: &str,
    ) -> Result<Self> {
        let foreground = GetForegroundWindow();
        let monitor = MonitorFromWindow(foreground, MONITOR_DEFAULTTOPRIMARY);
        let mut monitor_info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let _ = GetMonitorInfoW(monitor, &mut monitor_info);
        let work = monitor_info.rcWork;
        let style = WS_CAPTION | WS_SYSMENU | WS_POPUP;
        let window = CreateWindowExW(
            CAPTION_EX,
            CLASS,
            w!("Indexer Settings"),
            style,
            work.left,
            work.top,
            640,
            440,
            Some(owner),
            None,
            Some(instance),
            None,
        )?;
        set_caption_theme(window);
        let dpi = window_dpi(window);
        let scale = |n| (n * dpi as i32 + 48) / 96;
        let mut result = (|| {
            let borders = [0, 0, scale(730), scale(SETTINGS_HEIGHT)];
            let mut area = RECT {
                left: borders[0],
                top: borders[1],
                right: borders[2],
                bottom: borders[3],
            };
            AdjustWindowRectExForDpi(&mut area, style, false, CAPTION_EX, dpi)?;
            let width = area.right - area.left;
            let height = area.bottom - area.top;
            let x = work.left + ((work.right - work.left - width) / 2).max(0);
            let y = work.top + ((work.bottom - work.top - height) / 2).max(0);
            SetWindowPos(
                window,
                None,
                x,
                y,
                width,
                height,
                SWP_NOZORDER | SWP_NOACTIVATE,
            )?;
            let window_layout =
                WindowLayout::install(window, dpi, SETTINGS_FONTS, Some(reflow_settings))?;
            let layout = Layout {
                window,
                instance,
                dpi,
                layout: &window_layout,
                page: None,
            };
            layout.label(0, "Settings", [24, 26, 138, 32], 1)?;
            for (index, (_, label)) in SettingsPage::ALL.into_iter().enumerate() {
                layout.button(
                    NAV_FIRST + index,
                    label,
                    [20, 74 + index as i32 * 40, 138, 34],
                )?;
            }

            layout.child(
                w!("SCROLLBAR"),
                SETTINGS_NAV_SCROLL,
                "",
                [157, 74, 15, 352],
                WS_EX_LEFT,
                WS_TABSTOP | WINDOW_STYLE(SBS_VERT as u32),
                0,
            )?;

            let keyboard = layout.page(SettingsPage::Keyboard.id(0));
            keyboard.label(0, "Keyboard", [188, 26, 514, 33], 1)?;
            keyboard.label(
                HELP,
                "Set the keys that turn hint mode on and navigate apps.",
                [188, 61, 514, 22],
                3,
            )?;
            keyboard.label(0, "Global shortcuts", [188, 116, 196, 22], 0)?;
            keyboard.label(
                HELP,
                "Use Off to disable direct search",
                [188, 139, 196, 20],
                3,
            )?;
            keyboard.label(HELP, "Activate hint mode", [388, 101, 156, 18], 3)?;
            keyboard.label(HELP, "Direct search", [550, 101, 156, 18], 3)?;
            let activate = keyboard.edit(ACTIVATE, &config.activate, [388, 123, 150, 27], 50)?;
            let direct_search = keyboard.edit(
                DIRECT_SEARCH,
                &config.direct_search,
                [550, 123, 156, 27],
                50,
            )?;

            keyboard.label(0, "In hint mode", [188, 179, 196, 22], 0)?;
            keyboard.label(
                HELP,
                "Use Space or F1–F11 to search",
                [188, 201, 196, 20],
                3,
            )?;
            keyboard.label(HELP, "Refresh hints", [388, 164, 156, 18], 3)?;
            keyboard.label(HELP, "Find apps and files", [550, 164, 156, 18], 3)?;
            let refresh = keyboard.edit(REFRESH, &config.refresh, [388, 186, 150, 27], 5)?;
            let search = keyboard.edit(FILE_SEARCH, &config.file_search, [550, 186, 156, 27], 5)?;

            keyboard.label(0, "Hint letters", [188, 237, 190, 22], 0)?;
            keyboard.label(HELP, "At least 6 distinct letters", [188, 260, 190, 20], 3)?;
            let alphabet = keyboard.edit(ALPHABET, &config.alphabet, [388, 238, 318, 27], 26)?;

            keyboard.label(0, "Switch between apps", [188, 301, 190, 22], 0)?;
            keyboard.label(HELP, "Shift+Left / Shift+Right", [188, 323, 190, 20], 3)?;
            keyboard.label(HELP, "Previous", [388, 286, 150, 18], 3)?;
            keyboard.label(HELP, "Next", [550, 286, 156, 18], 3)?;
            let previous =
                keyboard.edit(PREVIOUS, &config.previous_app, [388, 308, 150, 27], 20)?;
            let next = keyboard.edit(NEXT, &config.next_app, [550, 308, 156, 27], 20)?;
            keyboard.button(SHORTCUTS, "App shortcuts…", [188, 355, 143, 32])?;
            keyboard.label(HELP, "Double-click key", [388, 343, 150, 18], 3)?;
            let double_click =
                keyboard.edit(DOUBLE_CLICK, &config.double_click, [388, 364, 150, 27], 5)?;
            keyboard.label(HELP, "F1–F11 or Off", [550, 369, 156, 18], 3)?;

            let look = layout.page(SettingsPage::Appearance.id(0));
            look.label(0, "Appearance", [188, 26, 514, 33], 1)?;
            look.label(
                HELP,
                "Use hex colors such as #00D2FF.",
                [188, 61, 240, 23],
                3,
            )?;
            let light_theme = look.check(
                LIGHT_THEME,
                "Use light theme",
                [440, 57, 224, 29],
                config.appearance.theme == Theme::Light,
            )?;
            let values = appearance_values(&config.appearance);
            let mut appearance = [HWND::default(); 5];
            for (index, (id, label, limit)) in [
                (BUTTON_COLOR, "Primary button color", 8),
                (HINT_BACKGROUND, "Hint background", 8),
                (HINT_TEXT, "Hint text color", 8),
                (HINT_SIZE, "Hint size (12–22)", 3),
                (DIM_PERCENT, "Overlay dimming (%)", 3),
            ]
            .into_iter()
            .enumerate()
            {
                let y = 107 + index as i32 * 39;
                look.label(0, label, [188, y + 3, 246, 22], 0)?;
                let width = if index < COLOR_FIELDS.len() { 100 } else { 132 };
                appearance[index] = look.edit(id, &values[index], [440, y, width, 27], limit)?;
                if let Some((_, name)) = COLOR_FIELDS.get(index) {
                    look.button(
                        COLOR_PREVIEW_FIRST + index,
                        &format!("Choose {name}"),
                        [546, y, 26, 27],
                    )?;
                }
            }
            look.label(COLOR_TARGET, COLOR_FIELDS[0].1, [590, 108, 116, 22], 3)?;
            for (index, scheme) in COLOR_SCHEMES.iter().enumerate() {
                let x = 590 + (index % 3) as i32 * 36;
                let y = 132 + (index / 3) as i32 * 25;
                look.button(
                    COLOR_SWATCH_FIRST + index,
                    &format!("#{:06X}", scheme[0]),
                    [x, y, 30, 20],
                )?;
            }
            look.button(COLOR_MORE, "More colors…", [590, 210, 102, 27])?;
            look.button(RANDOM_COLORS, "Randomize colors", [440, 299, 132, 28])?;
            look.label(0, "Show in hints", [188, 337, 242, 21], 0)?;
            let menus = look.check(
                MENUS,
                "Menus and toolbars",
                [188, 363, 190, 28],
                config.show_menus,
            )?;
            let window_buttons = look.check(
                WINDOW_BUTTONS,
                "Window buttons",
                [394, 363, 218, 28],
                config.show_window_buttons,
            )?;

            let file_search = layout.page(SettingsPage::Search.id(0));
            file_search.label(0, "Search", [188, 26, 514, 33], 1)?;
            file_search.label(0, "Recent file lookback (days)", [188, 77, 244, 24], 0)?;
            let recent_days = file_search.edit(
                RECENT_DAYS,
                &config.recent_file_days.to_string(),
                [440, 75, 72, 27],
                3,
            )?;
            file_search.label(
                HELP,
                "Choose 0–365 days. Use 0 to hide the recent files list.",
                [188, 109, 514, 23],
                3,
            )?;
            file_search.button(EMAIL_ACCOUNTS, "Email accounts  ›", [188, 153, 165, 32])?;
            file_search.label(
                HELP,
                "Choose which mail to search and where to open it.",
                [188, 192, 509, 20],
                3,
            )?;

            file_search.button(OPEN_CLOUD_FOLDERS, "Cloud folders  ›", [188, 229, 165, 32])?;
            file_search.label(
                HELP,
                "Choose which synced folders to include in file search.",
                [188, 268, 509, 20],
                3,
            )?;
            file_search.button(OPEN_MESSAGING, "Messaging  ›", [188, 305, 165, 32])?;
            file_search.label(
                HELP,
                "Search messages from Slack and Teams.",
                [188, 344, 509, 20],
                3,
            )?;
            let messaging = layout.page(SettingsPage::Messaging.id(0));
            messaging.label(0, "Messaging", [188, 26, 514, 33], 1)?;
            messaging.label(
                HELP,
                "Search with @slack, @teams or @chat. Message indexes are stored on this PC.",
                [188, 65, 509, 21],
                3,
            )?;
            for source in crate::messaging::Source::ALL {
                let index = source as usize;
                let top = 105 + index as i32 * 140;
                messaging.check(
                    MESSAGE_ENABLE + index,
                    &format!("Index {} messages", source.label()),
                    [188, top, 300, 26],
                    config.messaging.enabled(source),
                )?;
                let slack = source == crate::messaging::Source::Slack;
                let connected = source.connected();
                let can_connect = source.ready_to_connect();
                messaging.label(
                    HELP,
                    if slack {
                        "Sign in to your Slack workspace."
                    } else {
                        "Sign in with your work or school account."
                    },
                    [188, top + 54, 275, 22],
                    3,
                )?;
                let connect = messaging.button(
                    MESSAGE_CONNECT + index,
                    if connected {
                        "Disconnect"
                    } else {
                        source.connect_title()
                    },
                    [475, top + 51, 120, 30],
                )?;
                let _ = EnableWindow(connect, connected || can_connect);
                let sync =
                    messaging.button(MESSAGE_SYNC + index, "Sync now", [607, top + 51, 90, 30])?;
                let _ = EnableWindow(sync, source.connected() && config.messaging.enabled(source));
                messaging.label(
                    MESSAGE_STATUS + index,
                    if connected {
                        "Account connected."
                    } else if can_connect {
                        "Connect an authorized account to index messages."
                    } else {
                        source.registration_required()
                    },
                    [188, top + 83, 509, 32],
                    3,
                )?;
                messaging.label(MESSAGE_STORAGE + index, "", [188, top + 115, 509, 22], 3)?;
            }
            messaging.label(
                HELP,
                "Save after changing a checkbox. Turning it off clears that local index.",
                [188, 384, 509, 23],
                3,
            )?;
            let cloud = layout.page(SettingsPage::CloudFolders.id(0));
            cloud.label(0, "Cloud folders", [188, 26, 514, 33], 1)?;
            cloud.label(
                HELP,
                "Index file names and dates from folders synced to this PC.",
                [188, 65, 509, 20],
                3,
            )?;
            for (index, provider) in Provider::ALL.into_iter().enumerate() {
                let y = 93 + index as i32 * 61;
                cloud.check(
                    CLOUD_ENABLE + index,
                    provider.label(),
                    [188, y, 168, 22],
                    false,
                )?;
                cloud.label(CLOUD_STATUS + index, "Detecting…", [364, y, 334, 22], 3)?;
                cloud.edit(CLOUD_PATH + index, "", [188, y + 26, 392, 28], 1024)?;
                cloud.button(
                    CLOUD_BROWSE + index,
                    "Choose folder…",
                    [590, y + 26, 107, 28],
                )?;
            }
            fill_cloud_preferences(window, &config.cloud_folders);
            let info = layout.page(SettingsPage::Information.id(0));
            info.label(0, "Information", [188, 26, 380, 33], 1)?;
            info.button(INFO_REFRESH, "Refresh", [595, 28, 102, 30])?;
            info.label(
                INFO_LAST_SYNC,
                "Last successful sync: Checking…",
                [188, 65, 509, 22],
                3,
            )?;
            info.label(HELP, "Indexed items", [322, 93, 85, 22], 3)?;
            info.label(HELP, "Disk Use", [412, 93, 65, 22], 3)?;
            info.label(HELP, "Last sync", [482, 93, 102, 22], 3)?;
            let row_y = |index: usize| 118 + index as i32 * 31;
            for source in IndexSource::ALL {
                let index = source as usize;
                let y = row_y(index);
                info.label(0, source.label(), [188, y, 127, 24], 0)?;
                info.label(INFO_COUNT + index, "—", [322, y, 85, 24], 0)?;
                info.label(INFO_DISK_USE + index, "—", [412, y, 65, 24], 0)?;
                info.label(INFO_SOURCE_SYNC + index, "—", [482, y + 2, 102, 22], 3)?;
                let action =
                    info.button(INFO_SYNC_NOW + index, "Sync now", [588, y - 1, 26, 26])?;
                let _ = EnableWindow(action, false);
            }
            for (offset, name) in ["Other app data", "Total on disk"].into_iter().enumerate() {
                let index = IndexSource::ALL.len() + offset;
                let y = row_y(index);
                info.label(0, name, [188, y, 127, 24], 0)?;
                info.label(INFO_DISK_USE + index, "—", [412, y, 65, 24], 0)?;
            }
            info.label(INFO_SYNC_MESSAGE, "", [188, 365, 509, 22], 3)?;
            info.label(INFO_STATUS, "", [188, 389, 509, 22], 3)?;
            info.label(
                HELP,
                "Windows Search maintains a separate catalog.",
                [188, 416, 509, 22],
                3,
            )?;

            let email_page = layout.page(SettingsPage::EmailAccounts.id(0));
            email_page.label(0, "Email accounts", [188, 26, 514, 33], 1)?;
            let view = email_page.child(
                w!("STATIC"),
                EMAIL_VIEW,
                "",
                [188, EMAIL_TOP, 533, EMAIL_HEIGHT],
                WS_EX_CONTROLPARENT,
                WS_VSCROLL | WS_CLIPCHILDREN,
                0,
            )?;
            let _ = SetWindowSubclass(view, Some(email_view_proc), 1, 0);
            let email = Layout {
                window: view,
                ..email_page
            };
            let e = |[x, y, width, height]: [i32; 4]| [x - 188, y - EMAIL_TOP, width, height];
            email.label(0, "Open results in", e([188, 72, 170, 24]), 0)?;
            let preferred_mail = email.child(
                w!("COMBOBOX"),
                PREFERRED_MAIL_APP,
                "",
                e([361, 69, 336, 230]),
                WS_EX_LEFT,
                WS_TABSTOP | WS_VSCROLL | WINDOW_STYLE(CBS_DROPDOWNLIST as u32),
                0,
            )?;
            email.label(
                DETECTED_MAIL_APPS,
                "Detecting installed mail apps…",
                e([188, 106, 509, 20]),
                3,
            )?;
            email.label(
                HELP,
                "Accounts searched with @m · Read-only access",
                e([188, 143, 509, 21]),
                3,
            )?;
            let outlook_search = email.check(
                OUTLOOK_SEARCH,
                "Search my classic Outlook profile",
                e([188, 177, 298, 26]),
                config.outlook_search,
            )?;
            email.button(LIST_INBOXES, "List accounts…", e([492, 170, 205, 36]))?;
            let outlook_inboxes = email.edit(
                INBOX_NAMES,
                &config.outlook_inboxes.join("; "),
                e([188, 218, 509, 29]),
                2048,
            )?;
            SendMessageW(
                outlook_inboxes,
                EM_SETCUEBANNER,
                Some(WPARAM(1)),
                Some(LPARAM(
                    w!("Account or archive names, separated by semicolons").as_ptr() as isize,
                )),
            );
            let outlook_subfolders = email.check(
                OUTLOOK_SUBFOLDERS,
                "Include Inbox subfolders",
                e([188, 253, 231, 25]),
                config.outlook_subfolders,
            )?;
            let outlook_all_folders = email.check(
                OUTLOOK_ALL_FOLDERS,
                "All account folders",
                e([441, 253, 256, 25]),
                config.outlook_all_folders,
            )?;
            let _ = EnableWindow(outlook_subfolders, !config.outlook_all_folders);
            email.label(
                OUTLOOK_SETUP_STATUS,
                if config.outlook_search {
                    "Save to build or refresh the local index."
                } else {
                    "Outlook search is off."
                },
                e([188, 284, 509, 20]),
                3,
            )?;
            email.label(OUTLOOK_SETUP_COUNT, "", e([188, 306, 509, 20]), 3)?;
            email.child(
                w!("LISTBOX"),
                OUTLOOK_ACCOUNT_COUNTS,
                "",
                e([188, 331, 509, 34]),
                WS_EX_LEFT,
                WS_BORDER | WS_VSCROLL | WS_TABSTOP | WINDOW_STYLE(LBS_NOINTEGRALHEIGHT as u32),
                3,
            )?;

            let google_connected = crate::gmail::connected();
            email.label(0, "Google account", e([188, 390, 297, 25]), 0)?;
            email.button(
                CONNECT_GMAIL,
                if google_connected {
                    "Disconnect"
                } else {
                    GOOGLE_SIGN_IN
                },
                e(GOOGLE_ACTION_RECT),
            )?;
            let google_status = if google_connected {
                crate::gmail::status()
            } else {
                "Sign-in uses a Google Desktop OAuth JSON file.".into()
            };
            email.label(GMAIL_STATUS, &google_status, e(GOOGLE_STATUS_RECT), 3)?;

            let microsoft_connected = crate::microsoft_mail::connected();
            email.label(0, "Microsoft account", e([188, 465, 297, 25]), 0)?;
            email.button(
                MICROSOFT_ACCOUNT,
                if microsoft_connected {
                    "Disconnect"
                } else {
                    MICROSOFT_SIGN_IN
                },
                e(MICROSOFT_ACTION_RECT),
            )?;
            email.label(
                MICROSOFT_STATUS,
                &crate::microsoft_mail::status(),
                e(MICROSOFT_STATUS_RECT),
                3,
            )?;

            let mut child = GetWindow(view, GW_CHILD);
            while let Ok(control) = child {
                let _ = SetWindowSubclass(control, Some(email_child_proc), 2, 0);
                child = GetWindow(control, GW_HWNDNEXT);
            }
            scroll_email_view(view, 0);

            let microsoft = layout.page(SettingsPage::MicrosoftSetup.id(0));
            microsoft.label(0, "Connect Microsoft", [188, 26, 385, 33], 1)?;
            microsoft.button(BACK_TO_EMAIL, "‹ Email accounts", [565, 29, 132, 28])?;
            microsoft.label(
                HELP,
                "Use your Microsoft Entra app registration to grant read access to mail.",
                [188, 70, 509, 20],
                3,
            )?;
            microsoft.label(0, "Application (client) ID", [188, 109, 509, 20], 0)?;
            let microsoft_client = microsoft.edit(
                MICROSOFT_CLIENT,
                &crate::microsoft_mail::client_id(),
                [188, 133, 290, 28],
                36,
            )?;
            microsoft.button(
                CONNECT_MICROSOFT,
                "Continue to Microsoft…",
                [492, 132, 205, 30],
            )?;
            microsoft.label(
                MICROSOFT_STATUS,
                &crate::microsoft_mail::status(),
                [188, 180, 509, 20],
                3,
            )?;

            let profiles = layout.page(SettingsPage::Profiles.id(0));
            profiles.label(0, "Profiles", [188, 26, 514, 33], 1)?;
            profiles.label(
                HELP,
                "Save or load your shortcuts and preferences as a YAML file.",
                [188, 61, 514, 22],
                3,
            )?;
            profiles.button(IMPORT_YAML, "Import YAML…", [188, 106, 135, 32])?;
            profiles.button(EXPORT_YAML, "Export YAML…", [335, 106, 135, 32])?;
            profiles.button(DEFAULTS, "Restore defaults", [188, 167, 143, 32])?;
            profiles.label(
                HELP,
                "Save to apply an imported profile or restored defaults.",
                [188, 213, 514, 22],
                3,
            )?;

            let keys = layout.page(SettingsPage::Layout.id(0));
            keys.label(0, "Keyboard layout", [188, 26, 514, 33], 1)?;
            keys.label(
                HELP,
                "Choose a layout to put home-row letters first.",
                [188, 61, 514, 22],
                3,
            )?;
            keys.button(PRESET_QWERTY, "QWERTY", [188, 102, 120, 32])?;
            keys.button(PRESET_AZERTY, "AZERTY", [320, 102, 120, 32])?;
            keys.button(PRESET_QWERTZ, "QWERTZ", [452, 102, 120, 32])?;
            let preview = match config.alphabet.as_str() {
                "QSDFGHJKLMAZERTYUIOPWXCVBN" => {
                    "A Z E R T Y U I O P\nQ S D F G H J K L M\n  W X C V B N"
                }
                "ASDFGHJKLQWERTZUIOPYXCVBNM" => {
                    "Q W E R T Z U I O P\nA S D F G H J K L\n  Y X C V B N M"
                }
                _ => "Q W E R T Y U I O P\nA S D F G H J K L\n  Z X C V B N M",
            };
            keys.label(PRESET_PREVIEW, preview, [200, 154, 490, 112], 4)?;
            keys.label(
                HELP,
                "Windows controls the physical keyboard layout.",
                [188, 288, 514, 22],
                3,
            )?;
            keys.label(
                HELP,
                "Save applies the preset. You can also edit hint letters.",
                [188, 316, 514, 22],
                3,
            )?;
            keys.label(HELP, "Back", [188, 344, 110, 18], 3)?;
            let go_back = keys.edit(GO_BACK, &config.go_back, [188, 365, 110, 27], 20)?;
            keys.label(HELP, "Forward", [320, 344, 110, 18], 3)?;
            let go_forward = keys.edit(GO_FORWARD, &config.go_forward, [320, 365, 110, 27], 20)?;
            keys.label(HELP, "Last app", [452, 344, 110, 18], 3)?;
            let last_app = keys.edit(LAST_APP, &config.last_app, [452, 365, 110, 27], 20)?;

            let status = layout.label(STATUS, warning, [188, 417, 518, 20], 3)?;
            layout.button(CLOSE, "Close", [546, 439, 74, 32])?;
            layout.button(SAVE, "Save", [632, 439, 74, 32])?;
            Ok(Self {
                window,
                activate,
                direct_search,
                refresh,
                double_click,
                search,
                alphabet,
                previous,
                next,
                go_back,
                go_forward,
                last_app,
                menus,
                window_buttons,
                appearance,
                light_theme,
                recent_days,
                outlook_search,
                outlook_inboxes,
                outlook_subfolders,
                outlook_all_folders,
                preferred_mail,
                mail_apps: Vec::new(),
                microsoft_client,
                imported_shortcuts: None,
                status,
            })
        })();
        if let Ok(panel) = &mut result {
            panel.set_mail_apps(&[], config.preferred_mail_app.as_ref());
            show_settings_page(window, SettingsPage::Keyboard);
            let _ = ShowWindow(window, SW_SHOW);
            let _ = SetForegroundWindow(window);
            let _ = SetFocus(Some(panel.activate));
        } else {
            let _ = DestroyWindow(window);
        }
        result
    }

    pub unsafe fn read(&self, saved: &Config) -> std::result::Result<Config, String> {
        let [
            button_color,
            hint_background,
            hint_text,
            hint_size,
            dim_percent,
        ] = self.appearance.map(|window| read_text(window));
        Ok(Config {
            version: crate::config::VERSION,
            activate: read_text(self.activate),
            direct_search: read_text(self.direct_search),
            refresh: read_text(self.refresh),
            double_click: read_text(self.double_click),
            file_search: read_text(self.search),
            alphabet: read_text(self.alphabet),
            previous_app: read_text(self.previous),
            next_app: read_text(self.next),
            go_back: read_text(self.go_back),
            go_forward: read_text(self.go_forward),
            last_app: read_text(self.last_app),
            show_menus: checked(self.menus),
            show_window_buttons: checked(self.window_buttons),
            app_shortcuts: self
                .imported_shortcuts
                .as_ref()
                .unwrap_or(&saved.app_shortcuts)
                .clone(),
            appearance: Appearance {
                theme: if checked(self.light_theme) {
                    Theme::Light
                } else {
                    Theme::Dark
                },
                button_color,
                hint_background,
                hint_text,
                hint_size: hint_size
                    .trim()
                    .parse()
                    .map_err(|_| "Hint size must be between 12 and 22.")?,
                dim_percent: dim_percent
                    .trim()
                    .parse()
                    .map_err(|_| "Overlay dimming must be between 0 and 90%.")?,
            },
            recent_file_days: read_text(self.recent_days)
                .trim()
                .parse()
                .map_err(|_| "Recent file lookback must be between 0 and 365 days.")?,
            preferred_mail_app: self.selected_mail_app(),
            cloud_folders: read_cloud_preferences(self.window)?,
            messaging: crate::messaging::Preferences {
                slack: self.messaging_enabled(crate::messaging::Source::Slack),
                teams: self.messaging_enabled(crate::messaging::Source::Teams),
            },
            outlook_search: checked(self.outlook_search),
            outlook_inboxes: read_text(self.outlook_inboxes)
                .split(';')
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
                .collect(),
            outlook_subfolders: checked(self.outlook_subfolders),
            outlook_all_folders: checked(self.outlook_all_folders),
        })
    }

    pub unsafe fn status(&self, text: &str) {
        set_text(self.status, text);
    }

    pub unsafe fn cloud_status(
        &self,
        snapshot: &cloud_folders::Snapshot,
        status: &cloud_folders::Status,
        busy: bool,
    ) {
        for (index, provider) in Provider::ALL.into_iter().enumerate() {
            let folders = snapshot.folders(provider);
            let count = folders.len();
            let text = if let Some(state) = status.get(&provider) {
                if busy {
                    "Checking folders…".into()
                } else if state.incomplete {
                    format!("{} indexed · Some folders unavailable", state.indexed)
                } else {
                    format!("{} files indexed", state.indexed)
                }
            } else if count > 0 {
                format!("{count} folders available")
            } else if provider.installed(&self.mail_apps) {
                "App detected · Choose its sync folder".into()
            } else {
                "No folder detected".into()
            };
            if let Ok(label) = GetDlgItem(
                Some(self.window),
                SettingsPage::CloudFolders.id(CLOUD_STATUS + index) as i32,
            ) {
                set_text(label, &text);
            }
            if let Ok(edit) = GetDlgItem(
                Some(self.window),
                SettingsPage::CloudFolders.id(CLOUD_PATH + index) as i32,
            ) {
                let hint = folders.first().map_or_else(
                    || "Automatic folder detection".into(),
                    |path| path.to_string_lossy().into_owned(),
                );
                let hint = wide(&hint);
                SendMessageW(
                    edit,
                    EM_SETCUEBANNER,
                    Some(WPARAM(1)),
                    Some(LPARAM(hint.as_ptr() as isize)),
                );
            }
        }
    }

    unsafe fn messaging_control(
        &self,
        source: crate::messaging::Source,
        base: usize,
    ) -> Result<HWND> {
        GetDlgItem(
            Some(self.window),
            SettingsPage::Messaging.id(base + source as usize) as i32,
        )
    }

    unsafe fn messaging_enabled(&self, source: crate::messaging::Source) -> bool {
        self.messaging_control(source, MESSAGE_ENABLE)
            .is_ok_and(|button| checked(button))
    }

    pub unsafe fn messaging_status(
        &self,
        source: crate::messaging::Source,
        state: SyncStatus,
        message: &str,
    ) {
        let connected = source.connected();
        if let Ok(label) = self.messaging_control(source, MESSAGE_STATUS) {
            set_text(label, message);
        }
        if let Ok(button) = self.messaging_control(source, MESSAGE_CONNECT) {
            set_text(
                button,
                if connected {
                    "Disconnect"
                } else {
                    source.connect_title()
                },
            );
            let _ = EnableWindow(
                button,
                connected || (!state.busy && source.ready_to_connect()),
            );
        }
        if let Ok(button) = self.messaging_control(source, MESSAGE_SYNC) {
            set_text(button, if state.busy { "Syncing…" } else { "Sync now" });
            let _ = EnableWindow(button, state.can_start());
        }
    }

    pub unsafe fn sync_button(&self, source: IndexSource, state: SyncStatus) {
        if let Ok(button) = GetDlgItem(
            Some(self.window),
            SettingsPage::Information.id(INFO_SYNC_NOW + source as usize) as i32,
        ) {
            set_text(button, if state.busy { "Syncing…" } else { "Sync now" });
            let _ = EnableWindow(button, state.can_start());
        }
    }

    pub unsafe fn sync_message(&self, message: &str) {
        if let Ok(label) = GetDlgItem(
            Some(self.window),
            SettingsPage::Information.id(INFO_SYNC_MESSAGE) as i32,
        ) {
            set_text(label, message);
        }
    }

    pub unsafe fn storage_info(
        &self,
        result: &std::result::Result<crate::storage_info::StorageInfo, String>,
    ) {
        let control = |id| GetDlgItem(Some(self.window), SettingsPage::Information.id(id) as i32);
        let Ok(label) = control(INFO_STATUS) else {
            return;
        };
        let info = match result {
            Ok(info) => info,
            Err(error) => {
                set_text(label, error);
                if let Ok(sync) = control(INFO_LAST_SYNC) {
                    set_text(sync, "Last successful sync: Date unavailable");
                }
                return;
            }
        };
        use crate::storage_info::{size_label, sync_date, sync_label};
        set_text(label, "");
        if let Ok(label) = control(INFO_LAST_SYNC) {
            set_text(label, &sync_label(info.last_sync()));
        }
        for provider in crate::messaging::Source::ALL {
            if let Ok(label) = self.messaging_control(provider, MESSAGE_STORAGE) {
                let row = info.source(IndexSource::from_messaging(provider));
                let count = row.count.map_or_else(
                    || "Count unavailable".into(),
                    |count| format!("{count} indexed"),
                );
                let date = row
                    .last_sync
                    .and_then(sync_date)
                    .unwrap_or_else(|| "—".into());
                set_text(
                    label,
                    &format!("{count} · {} · Last sync: {date}", size_label(row.bytes)),
                );
            }
        }
        for source in IndexSource::ALL {
            let index = source as usize;
            let row = info.source(source);
            if let Ok(label) = control(INFO_SOURCE_SYNC + index) {
                let date = row.last_sync.and_then(sync_date);
                set_text(label, date.as_deref().unwrap_or("—"));
            }
            if let Ok(label) = control(INFO_COUNT + index) {
                let value = row
                    .count
                    .map_or_else(|| "—".into(), |count| count.to_string());
                set_text(label, &value);
            }
            if let Ok(label) = control(INFO_DISK_USE + index) {
                set_text(label, &size_label(row.bytes));
            }
        }
        for (offset, bytes) in [info.other, info.total].into_iter().enumerate() {
            if let Ok(label) = control(INFO_DISK_USE + IndexSource::ALL.len() + offset) {
                set_text(label, &size_label(bytes));
            }
        }
    }

    pub unsafe fn mail_status(&self, source: crate::picker::CloudSource, status: &str, busy: bool) {
        let (label, action, connect_text, connected) = match source {
            crate::picker::CloudSource::Google => (
                GMAIL_STATUS,
                CONNECT_GMAIL,
                GOOGLE_SIGN_IN,
                crate::gmail::connected(),
            ),
            crate::picker::CloudSource::Microsoft => (
                MICROSOFT_STATUS,
                MICROSOFT_ACCOUNT,
                MICROSOFT_SIGN_IN,
                crate::microsoft_mail::connected(),
            ),
        };
        let control = |id| settings_item(self.window, SettingsPage::EmailAccounts.id(id));
        if let Ok(label) = control(label) {
            set_text(label, status);
        }
        if let Ok(button) = control(action) {
            set_text(
                button,
                if connected {
                    "Disconnect"
                } else {
                    connect_text
                },
            );
            let _ = EnableWindow(button, !busy);
        }
        if let crate::picker::CloudSource::Microsoft = source {
            let setup = |id| {
                GetDlgItem(
                    Some(self.window),
                    SettingsPage::MicrosoftSetup.id(id) as i32,
                )
            };
            if let Ok(label) = setup(MICROSOFT_STATUS) {
                set_text(label, status);
            }
            if let Ok(button) = setup(CONNECT_MICROSOFT) {
                let _ = EnableWindow(button, !busy && !connected);
            }
        }
    }

    pub unsafe fn microsoft_client_id(&self) -> String {
        read_text(self.microsoft_client).trim().to_owned()
    }

    pub unsafe fn selected_mail_app(&self) -> Option<InstalledApp> {
        let selection = SendMessageW(self.preferred_mail, CB_GETCURSEL, None, None).0;
        usize::try_from(selection)
            .ok()
            .and_then(|index| index.checked_sub(1))
            .and_then(|index| self.mail_apps.get(index).cloned())
    }

    pub unsafe fn set_mail_apps(
        &mut self,
        installed: &[InstalledApp],
        selected: Option<&InstalledApp>,
    ) {
        self.mail_apps = installed.to_vec();
        self.mail_apps
            .sort_by_cached_key(|app| (!apps::known_mail_app(app), app.name.to_ascii_lowercase()));
        if let Some(selected) = selected
            && !self
                .mail_apps
                .iter()
                .any(|app| app.id.eq_ignore_ascii_case(&selected.id))
        {
            self.mail_apps.insert(0, selected.clone());
        }
        SendMessageW(self.preferred_mail, CB_RESETCONTENT, None, None);
        for name in
            std::iter::once("Automatic").chain(self.mail_apps.iter().map(|app| app.name.as_str()))
        {
            let name = wide(name);
            SendMessageW(
                self.preferred_mail,
                CB_ADDSTRING,
                None,
                Some(LPARAM(name.as_ptr() as isize)),
            );
        }
        self.select_mail_app(selected);
        if installed.is_empty() {
            return;
        }
        let detected: Vec<_> = installed
            .iter()
            .filter(|app| apps::known_mail_app(app))
            .map(|app| app.name.as_str())
            .collect();
        let status = if detected.is_empty() {
            "Choose a mail app from your installed apps.".to_owned()
        } else {
            format!("Detected  {}", detected.join(" · "))
        };
        if let Ok(label) = settings_item(
            self.window,
            SettingsPage::EmailAccounts.id(DETECTED_MAIL_APPS),
        ) {
            set_text(label, &status);
        }
    }

    pub unsafe fn select_mail_app(&self, selected: Option<&InstalledApp>) {
        let selection = selected
            .and_then(|selected| {
                self.mail_apps
                    .iter()
                    .position(|app| app.id.eq_ignore_ascii_case(&selected.id))
            })
            .map_or(0, |index| index + 1);
        SendMessageW(
            self.preferred_mail,
            CB_SETCURSEL,
            Some(WPARAM(selection)),
            None,
        );
    }

    pub unsafe fn information_page_is_open(&self) -> bool {
        self.current_page() == SettingsPage::Information
    }

    pub unsafe fn shows_index_storage(&self) -> bool {
        self.current_page().shows_index_storage()
    }

    unsafe fn current_page(&self) -> SettingsPage {
        SettingsPage::from_window_value(GetWindowLongPtrW(self.window, GWLP_USERDATA))
    }

    pub unsafe fn email_page_is_open(&self) -> bool {
        IsWindow(Some(self.window)).as_bool()
            && GetWindowLongPtrW(self.window, GWLP_USERDATA) == SettingsPage::EmailAccounts as isize
    }

    pub unsafe fn outlook_status(&self, status: &str, count: &str, accounts: &[(String, u64)]) {
        for (id, value) in [(OUTLOOK_SETUP_STATUS, status), (OUTLOOK_SETUP_COUNT, count)] {
            if let Ok(label) = settings_item(self.window, SettingsPage::EmailAccounts.id(id)) {
                set_text(label, value);
            }
        }
        if let Ok(list) = settings_item(
            self.window,
            SettingsPage::EmailAccounts.id(OUTLOOK_ACCOUNT_COUNTS),
        ) {
            let top = SendMessageW(list, LB_GETTOPINDEX, None, None).0.max(0);
            SendMessageW(list, WM_SETREDRAW, Some(WPARAM(0)), None);
            SendMessageW(list, LB_RESETCONTENT, None, None);
            for (name, count) in accounts {
                let label = wide(&format!("{count}    {name}"));
                SendMessageW(
                    list,
                    LB_ADDSTRING,
                    None,
                    Some(LPARAM(label.as_ptr() as isize)),
                );
            }
            if top > 0 {
                SendMessageW(list, LB_SETTOPINDEX, Some(WPARAM(top as usize)), None);
            }
            SendMessageW(list, WM_SETREDRAW, Some(WPARAM(1)), None);
            let _ = InvalidateRect(Some(list), None, true);
        }
    }
}

fn appearance_values(appearance: &Appearance) -> [String; 5] {
    [
        appearance.button_color.clone(),
        appearance.hint_background.clone(),
        appearance.hint_text.clone(),
        appearance.hint_size.to_string(),
        appearance.dim_percent.to_string(),
    ]
}

unsafe fn fill_cloud_preferences(window: HWND, values: &cloud_folders::Preferences) {
    for (index, provider) in Provider::ALL.into_iter().enumerate() {
        let preference = values.get(&provider);
        if let Ok(check) = GetDlgItem(
            Some(window),
            SettingsPage::CloudFolders.id(CLOUD_ENABLE + index) as i32,
        ) {
            set_check(check, preference.is_some_and(|value| value.enabled));
        }
        if let Ok(edit) = GetDlgItem(
            Some(window),
            SettingsPage::CloudFolders.id(CLOUD_PATH + index) as i32,
        ) {
            let path = preference
                .and_then(|value| value.folder.as_ref())
                .map(|path| path.to_string_lossy());
            set_text(edit, path.as_deref().unwrap_or_default());
        }
    }
}

unsafe fn read_cloud_preferences(
    window: HWND,
) -> std::result::Result<cloud_folders::Preferences, String> {
    let mut values = cloud_folders::Preferences::new();
    for (index, provider) in Provider::ALL.into_iter().enumerate() {
        let control = |id| {
            GetDlgItem(
                Some(window),
                SettingsPage::CloudFolders.id(id + index) as i32,
            )
            .ok()
        };
        let enabled = control(CLOUD_ENABLE).is_some_and(|button| checked(button));
        let input = control(CLOUD_PATH)
            .map(|edit| read_text(edit))
            .unwrap_or_default();
        let folder = (!input.trim().is_empty()).then(|| PathBuf::from(input.trim()));
        if folder
            .as_deref()
            .is_some_and(|path| !cloud_folders::valid_folder(path))
        {
            return Err(format!("Choose a local folder for {}.", provider.label()));
        }
        if enabled || folder.is_some() {
            values.insert(provider, FolderPreference { enabled, folder });
        }
    }
    Ok(values)
}

unsafe fn pick_local_folder(owner: HWND) -> Option<PathBuf> {
    let dialog: IFileOpenDialog =
        CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
    let options = dialog.GetOptions().ok()?;
    dialog
        .SetOptions(
            options | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST | FOS_NOCHANGEDIR,
        )
        .ok()?;
    dialog.Show(Some(owner)).ok()?;
    let display = dialog
        .GetResult()
        .ok()?
        .GetDisplayName(SIGDN_FILESYSPATH)
        .ok()?;
    let path = PathBuf::from(std::ffi::OsString::from_wide(display.as_wide()));
    CoTaskMemFree(Some(display.0.cast()));
    Some(path)
}

pub unsafe fn fill_settings(window: HWND, config: &Config) {
    for source in crate::messaging::Source::ALL {
        if let Ok(button) = GetDlgItem(
            Some(window),
            SettingsPage::Messaging.id(MESSAGE_ENABLE + source as usize) as i32,
        ) {
            set_check(button, config.messaging.enabled(source));
        }
    }
    fill_cloud_preferences(window, &config.cloud_folders);
    for (id, text) in [
        (SettingsPage::Keyboard.id(ACTIVATE), &config.activate),
        (
            SettingsPage::Keyboard.id(DIRECT_SEARCH),
            &config.direct_search,
        ),
        (SettingsPage::Keyboard.id(REFRESH), &config.refresh),
        (
            SettingsPage::Keyboard.id(DOUBLE_CLICK),
            &config.double_click,
        ),
        (SettingsPage::Keyboard.id(FILE_SEARCH), &config.file_search),
        (SettingsPage::Keyboard.id(ALPHABET), &config.alphabet),
        (SettingsPage::Keyboard.id(PREVIOUS), &config.previous_app),
        (SettingsPage::Keyboard.id(NEXT), &config.next_app),
        (SettingsPage::Layout.id(GO_BACK), &config.go_back),
        (SettingsPage::Layout.id(GO_FORWARD), &config.go_forward),
        (SettingsPage::Layout.id(LAST_APP), &config.last_app),
        (
            SettingsPage::Search.id(RECENT_DAYS),
            &config.recent_file_days.to_string(),
        ),
        (
            SettingsPage::EmailAccounts.id(INBOX_NAMES),
            &config.outlook_inboxes.join("; "),
        ),
    ]
    .into_iter()
    .chain(
        [
            BUTTON_COLOR,
            HINT_BACKGROUND,
            HINT_TEXT,
            HINT_SIZE,
            DIM_PERCENT,
        ]
        .into_iter()
        .map(|id| SettingsPage::Appearance.id(id))
        .zip(appearance_values(&config.appearance).iter()),
    ) {
        if let Ok(control) = settings_item(window, id) {
            set_text(control, text);
        }
    }
    for (id, checked) in [
        (
            SettingsPage::EmailAccounts.id(OUTLOOK_ALL_FOLDERS),
            config.outlook_all_folders,
        ),
        (
            SettingsPage::EmailAccounts.id(OUTLOOK_SUBFOLDERS),
            config.outlook_subfolders,
        ),
        (
            SettingsPage::Appearance.id(LIGHT_THEME),
            config.appearance.theme == Theme::Light,
        ),
        (
            SettingsPage::EmailAccounts.id(OUTLOOK_SEARCH),
            config.outlook_search,
        ),
        (SettingsPage::Appearance.id(MENUS), config.show_menus),
        (
            SettingsPage::Appearance.id(WINDOW_BUTTONS),
            config.show_window_buttons,
        ),
    ] {
        if let Ok(control) = settings_item(window, id) {
            set_check(control, checked);
        }
    }
    if let Ok(field) = settings_item(window, SettingsPage::EmailAccounts.id(OUTLOOK_SUBFOLDERS)) {
        let _ = EnableWindow(field, !config.outlook_all_folders);
    }
}

impl Drop for Panel {
    fn drop(&mut self) {
        unsafe {
            if IsWindow(Some(self.window)).as_bool() {
                let _ = DestroyWindow(self.window);
            }
        }
    }
}

unsafe fn reflow_settings(window: HWND, _: &WindowLayout, old_dpi: u32, dpi: u32) {
    let page = SettingsPage::from_window_value(GetWindowLongPtrW(window, GWLP_USERDATA));
    layout_settings_menu(window, page, None);
    if let Ok(view) = settings_item(window, SettingsPage::EmailAccounts.id(EMAIL_VIEW)) {
        let old_pos = email_scroll_info(view).nPos;
        let reset = SCROLLINFO {
            cbSize: size_of::<SCROLLINFO>() as u32,
            fMask: SIF_POS,
            nPos: 0,
            ..Default::default()
        };
        SetScrollInfo(view, SB_VERT, &reset, false);
        scroll_email_view(view, rescale(old_pos, old_dpi, dpi));
    }
}

unsafe fn show_settings_page(window: HWND, page: SettingsPage) {
    SetWindowLongPtrW(window, GWLP_USERDATA, page as isize);
    let mut child = GetWindow(window, GW_CHILD);
    while let Ok(hwnd) = child {
        child = GetWindow(hwnd, GW_HWNDNEXT);
        let group = GetDlgCtrlID(hwnd).max(0) as usize / PAGE_STRIDE;
        if group > 0 {
            let _ = ShowWindow(
                hwnd,
                if group == page as usize {
                    SW_SHOWNA
                } else {
                    SW_HIDE
                },
            );
        }
    }
    layout_settings_menu(window, page, None);
    if page.shows_index_storage() {
        post_owner(window, FILE_INDEX_INFO, 0);
    }
    let _ = RedrawWindow(Some(window), None, None, RDW_INVALIDATE | RDW_ALLCHILDREN);
}

unsafe fn settings_item(window: HWND, id: usize) -> Result<HWND> {
    let page = SettingsPage::EmailAccounts;
    let parent = if id / PAGE_STRIDE == page as usize && id != page.id(EMAIL_VIEW) {
        GetDlgItem(Some(window), page.id(EMAIL_VIEW) as i32)?
    } else {
        window
    };
    GetDlgItem(Some(parent), id as i32)
}

unsafe fn email_scroll_info(view: HWND) -> SCROLLINFO {
    let mut info = SCROLLINFO {
        cbSize: size_of::<SCROLLINFO>() as u32,
        fMask: SIF_ALL,
        ..Default::default()
    };
    let _ = GetScrollInfo(view, SB_VERT, &mut info);
    info
}

unsafe fn scroll_email_view(view: HWND, target: i32) {
    let old = email_scroll_info(view).nPos;
    let dpi = window_dpi(view) as i32;
    let mut client = RECT::default();
    let _ = GetClientRect(view, &mut client);
    let viewport = client.bottom.max(1);
    let content = (EMAIL_CONTENT_HEIGHT * dpi + 48) / 96;
    let position = target.clamp(0, (content - viewport).max(0));
    let info = SCROLLINFO {
        cbSize: size_of::<SCROLLINFO>() as u32,
        fMask: SIF_RANGE | SIF_PAGE | SIF_POS | SIF_DISABLENOSCROLL,
        nMin: 0,
        nMax: content - 1,
        nPage: viewport as u32,
        nPos: position,
        ..Default::default()
    };
    SetScrollInfo(view, SB_VERT, &info, true);
    if position != old {
        let mut origin = POINT::default();
        let _ = ClientToScreen(view, &mut origin);
        let mut child = GetWindow(view, GW_CHILD);
        while let Ok(control) = child {
            let mut bounds = RECT::default();
            if GetWindowRect(control, &mut bounds).is_ok() {
                let _ = SetWindowPos(
                    control,
                    None,
                    bounds.left - origin.x,
                    bounds.top - origin.y + old - position,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOREDRAW,
                );
            }
            child = GetWindow(control, GW_HWNDNEXT);
        }
        let _ = RedrawWindow(
            Some(view),
            None,
            None,
            RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN,
        );
    }
}

unsafe extern "system" fn email_view_proc(
    view: HWND,
    message: u32,
    w: WPARAM,
    l: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    match message {
        WM_VSCROLL if l.0 == 0 => {
            let info = email_scroll_info(view);
            let line = 32 * window_dpi(view) as i32 / 96;
            let position = match SCROLLBAR_COMMAND((w.0 & 0xffff) as i32) {
                SB_LINEUP => info.nPos - line,
                SB_LINEDOWN => info.nPos + line,
                SB_PAGEUP => info.nPos - info.nPage as i32,
                SB_PAGEDOWN => info.nPos + info.nPage as i32,
                SB_THUMBTRACK | SB_THUMBPOSITION => info.nTrackPos,
                SB_TOP => 0,
                SB_BOTTOM => info.nMax,
                _ => info.nPos,
            };
            scroll_email_view(view, position);
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = (w.0 >> 16) as i16 as i32;
            let dpi = window_dpi(view) as i32;
            scroll_email_view(view, email_scroll_info(view).nPos - delta * dpi / 240);
            LRESULT(0)
        }
        WM_COMMAND | WM_DRAWITEM | WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
            if let Ok(window) = GetParent(view) {
                SendMessageW(window, message, Some(w), Some(l))
            } else {
                DefSubclassProc(view, message, w, l)
            }
        }
        _ => DefSubclassProc(view, message, w, l),
    }
}

unsafe extern "system" fn email_child_proc(
    control: HWND,
    message: u32,
    w: WPARAM,
    l: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    if message == WM_SETFOCUS
        && let Ok(view) = GetParent(control)
    {
        let mut bounds = RECT::default();
        let mut viewport = RECT::default();
        let mut top = POINT::default();
        if GetWindowRect(control, &mut bounds).is_ok()
            && GetClientRect(view, &mut viewport).is_ok()
            && ClientToScreen(view, &mut top).as_bool()
        {
            let correction =
                (bounds.top - top.y).min(0) + (bounds.bottom - top.y - viewport.bottom).max(0);
            if correction != 0 {
                scroll_email_view(view, email_scroll_info(view).nPos + correction);
            }
        }
    }
    DefSubclassProc(control, message, w, l)
}

unsafe fn menu_scroll_info(scrollbar: HWND) -> SCROLLINFO {
    let mut info = SCROLLINFO {
        cbSize: size_of::<SCROLLINFO>() as u32,
        fMask: SIF_ALL,
        ..Default::default()
    };
    let _ = GetScrollInfo(scrollbar, SB_CTL, &mut info);
    info
}

unsafe fn layout_settings_menu(window: HWND, page: SettingsPage, scroll_to: Option<i32>) {
    let Ok(scrollbar) = GetDlgItem(Some(window), SETTINGS_NAV_SCROLL as i32) else {
        return;
    };
    let dpi = window_dpi(window) as i32;
    let scale = |value| (value * dpi + 48) / 96;
    let mut client = RECT::default();
    let _ = GetClientRect(window, &mut client);
    let mut screen_top = POINT::default();
    let _ = ClientToScreen(window, &mut screen_top);
    let monitor = MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST);
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let visible_bottom = if GetMonitorInfoW(monitor, &mut info).as_bool() {
        client.bottom.min(info.rcWork.bottom - screen_top.y)
    } else {
        client.bottom
    };
    let slots = ((visible_bottom - scale(84)) / scale(40)).max(1);
    let rows: Vec<_> = SettingsPage::ALL
        .iter()
        .enumerate()
        .filter(|(_, (item, _))| !item.nested() || page.in_search())
        .collect();
    let active = if page == SettingsPage::MicrosoftSetup {
        SettingsPage::EmailAccounts
    } else {
        page
    };
    let previous = menu_scroll_info(scrollbar).nPos;
    let first = settings_menu_offset(
        rows.len() as i32,
        slots,
        previous,
        scroll_to,
        rows.iter()
            .position(|(_, (item, _))| *item == active)
            .map(|row| row as i32),
    );
    let scrollable = rows.len() as i32 > slots;
    let scrollbar_info = SCROLLINFO {
        cbSize: size_of::<SCROLLINFO>() as u32,
        fMask: SIF_RANGE | SIF_PAGE | SIF_POS,
        nMin: 0,
        nMax: rows.len() as i32 - 1,
        nPage: slots as u32,
        nPos: first,
        ..Default::default()
    };
    SetScrollInfo(scrollbar, SB_CTL, &scrollbar_info, true);
    let _ = SetWindowPos(
        scrollbar,
        None,
        scale(158),
        scale(74),
        scale(14),
        slots * scale(40) - scale(6),
        SWP_NOZORDER | SWP_NOACTIVATE,
    );
    let _ = ShowWindow(scrollbar, if scrollable { SW_SHOWNA } else { SW_HIDE });

    for (index, _) in SettingsPage::ALL.iter().enumerate() {
        let Ok(button) = GetDlgItem(Some(window), (NAV_FIRST + index) as i32) else {
            continue;
        };
        let row = rows
            .iter()
            .position(|(id, _)| *id == index)
            .map(|row| row as i32 - first);
        if let Some(row) = row.filter(|row| (0..slots).contains(row)) {
            let nested = SettingsPage::ALL[index].0.nested();
            let x = if nested { 34 } else { 20 };
            let width = if scrollable { 134 } else { 138 };
            let _ = SetWindowPos(
                button,
                None,
                scale(x),
                scale(74) + row * scale(40),
                scale(width + 20 - x),
                scale(34),
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            let _ = ShowWindow(button, SW_SHOWNA);
        } else {
            let _ = ShowWindow(button, SW_HIDE);
        }
    }
}

fn settings_menu_offset(
    row_count: i32,
    slots: i32,
    previous: i32,
    scroll_to: Option<i32>,
    active: Option<i32>,
) -> i32 {
    let limit = (row_count - slots).max(0);
    if let Some(target) = scroll_to {
        return target.clamp(0, limit);
    }
    let previous = previous.clamp(0, limit);
    active.map_or(previous, |row| {
        previous.clamp((row - slots + 1).max(0), row)
    })
}

unsafe fn scroll_settings_menu(window: HWND, bar: HWND, target: i32) {
    if IsWindowVisible(bar).as_bool() {
        let page = SettingsPage::from_window_value(GetWindowLongPtrW(window, GWLP_USERDATA));
        layout_settings_menu(window, page, Some(target));
    }
}

unsafe fn appearance_control(window: HWND, id: usize) -> Result<HWND> {
    GetDlgItem(Some(window), SettingsPage::Appearance.id(id) as i32)
}

unsafe fn color_target(window: HWND) -> usize {
    appearance_control(window, COLOR_TARGET)
        .map_or(0, |label| GetWindowLongPtrW(label, GWLP_USERDATA) as usize)
}

unsafe fn refresh_color_picker(window: HWND) {
    for id in (COLOR_SWATCH_FIRST..COLOR_SWATCH_FIRST + COLOR_SCHEMES.len())
        .chain(COLOR_PREVIEW_FIRST..COLOR_PREVIEW_FIRST + COLOR_FIELDS.len())
    {
        if let Ok(swatch) = appearance_control(window, id) {
            let _ = InvalidateRect(Some(swatch), None, false);
        }
    }
}

unsafe fn set_color_target(window: HWND, index: usize) {
    if let Ok(label) = appearance_control(window, COLOR_TARGET) {
        SetWindowLongPtrW(label, GWLP_USERDATA, index as isize);
        set_text(label, COLOR_FIELDS[index].1);
        for (offset, scheme) in COLOR_SCHEMES.iter().enumerate() {
            if let Ok(swatch) = appearance_control(window, COLOR_SWATCH_FIRST + offset) {
                set_text(swatch, &format!("#{:06X}", scheme[index]));
            }
        }
        refresh_color_picker(window);
    }
}

unsafe fn edit_color(window: HWND, index: usize) -> Option<u32> {
    let field = appearance_control(window, COLOR_FIELDS[index].0).ok()?;
    hex_color(read_text(field).trim())
}

unsafe fn set_edit_color(window: HWND, index: usize, color: u32) {
    if let Ok(field) = appearance_control(window, COLOR_FIELDS[index].0) {
        set_text(field, &format!("#{color:06X}"));
    }
}

unsafe fn randomize_colors(window: HWND) {
    let current = edit_color(window, 1);
    let random = CoCreateGuid().map_or_else(
        |_| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .subsec_nanos()
        },
        |guid| guid.data1,
    );
    let mut index = random as usize % COLOR_SCHEMES.len();
    if current == Some(COLOR_SCHEMES[index][1]) {
        index = (index + 1) % COLOR_SCHEMES.len();
    }
    for (field, color) in COLOR_SCHEMES[index].into_iter().enumerate() {
        set_edit_color(window, field, color);
    }
    if let Ok(status) = GetDlgItem(Some(window), STATUS as i32) {
        set_text(status, "Colors selected. Save to apply.");
    }
}

unsafe fn choose_custom_color(window: HWND) {
    let index = color_target(window);
    let Ok(field) = appearance_control(window, COLOR_FIELDS[index].0) else {
        return;
    };
    let selected = edit_color(window, index).unwrap_or(COLOR_SCHEMES[0][index]);
    let mut custom = [COLORREF(0x00ff_ffff); 16];
    for (color, scheme) in custom.iter_mut().zip(COLOR_SCHEMES) {
        *color = COLORREF(scheme[index].swap_bytes() >> 8);
    }
    let mut chooser = CHOOSECOLORW {
        lStructSize: size_of::<CHOOSECOLORW>() as u32,
        hwndOwner: window,
        rgbResult: COLORREF(selected.swap_bytes() >> 8),
        lpCustColors: custom.as_mut_ptr(),
        Flags: CC_RGBINIT | CC_FULLOPEN | CC_ENABLEHOOK,
        lCustData: LPARAM(field.0 as isize),
        lpfnHook: Some(position_color_dialog),
        ..Default::default()
    };
    if ChooseColorW(&mut chooser).as_bool() {
        set_edit_color(window, index, chooser.rgbResult.0.swap_bytes() >> 8);
    }
}

unsafe extern "system" fn position_color_dialog(
    dialog: HWND,
    msg: u32,
    _: WPARAM,
    l: LPARAM,
) -> usize {
    if msg == WM_INITDIALOG && l.0 != 0 {
        let chooser = &*(l.0 as *const CHOOSECOLORW);
        let field = HWND(chooser.lCustData.0 as *mut _);
        let mut anchor = RECT::default();
        let mut rect = RECT::default();
        let mut monitor = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetWindowRect(field, &mut anchor).is_ok()
            && GetWindowRect(dialog, &mut rect).is_ok()
            && GetMonitorInfoW(
                MonitorFromWindow(field, MONITOR_DEFAULTTONEAREST),
                &mut monitor,
            )
            .as_bool()
        {
            let area = monitor.rcWork;
            let width = rect.right - rect.left;
            let height = rect.bottom - rect.top;
            let x = if anchor.right + 8 + width <= area.right {
                anchor.right + 8
            } else {
                (anchor.left - width - 8).max(area.left)
            };
            let y = anchor.top.min(area.bottom - height).max(area.top);
            let _ = SetWindowPos(
                dialog,
                None,
                x,
                y,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }
    0
}

unsafe extern "system" fn procedure(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_SIZE if GetDlgItem(Some(hwnd), SETTINGS_NAV_SCROLL as i32).is_ok() => {
            let page = SettingsPage::from_window_value(GetWindowLongPtrW(hwnd, GWLP_USERDATA));
            layout_settings_menu(hwnd, page, None);
            DefWindowProcW(hwnd, msg, w, l)
        }
        WM_VSCROLL
            if l.0 != 0 && GetDlgCtrlID(HWND(l.0 as *mut _)) == SETTINGS_NAV_SCROLL as i32 =>
        {
            let bar = HWND(l.0 as *mut _);
            let info = menu_scroll_info(bar);
            let target = match SCROLLBAR_COMMAND((w.0 & 0xffff) as i32) {
                SB_LINEUP => info.nPos - 1,
                SB_LINEDOWN => info.nPos + 1,
                SB_PAGEUP => info.nPos - info.nPage as i32,
                SB_PAGEDOWN => info.nPos + info.nPage as i32,
                SB_THUMBTRACK | SB_THUMBPOSITION => info.nTrackPos,
                SB_TOP => 0,
                SB_BOTTOM => info.nMax,
                _ => info.nPos,
            };
            scroll_settings_menu(hwnd, bar, target);
            LRESULT(0)
        }
        WM_MOUSEWHEEL
            if let Ok(view) = settings_item(hwnd, SettingsPage::EmailAccounts.id(EMAIL_VIEW))
                && IsWindowVisible(view).as_bool()
                && {
                    let mut bounds = RECT::default();
                    let point = POINT {
                        x: l.0 as i16 as i32,
                        y: (l.0 >> 16) as i16 as i32,
                    };
                    GetWindowRect(view, &mut bounds).is_ok() && PtInRect(&bounds, point).as_bool()
                } =>
        {
            SendMessageW(view, msg, Some(w), Some(l))
        }
        WM_MOUSEWHEEL
            if let Ok(bar) = GetDlgItem(Some(hwnd), SETTINGS_NAV_SCROLL as i32)
                && IsWindowVisible(bar).as_bool() =>
        {
            let mut rect = RECT::default();
            let position = POINT {
                x: l.0 as i16 as i32,
                y: (l.0 >> 16) as i16 as i32,
            };
            let dpi = window_dpi(hwnd) as i32;
            if GetWindowRect(bar, &mut rect).is_ok()
                && position.x >= rect.left - 140 * dpi / 96
                && position.x < rect.right
                && position.y >= rect.top
                && position.y < rect.bottom
            {
                let delta = (w.0 >> 16) as i16 as i32;
                scroll_settings_menu(hwnd, bar, menu_scroll_info(bar).nPos - delta.signum());
                LRESULT(0)
            } else {
                DefWindowProcW(hwnd, msg, w, l)
            }
        }
        WM_COMMAND => {
            let control_id = w.0 & 0xffff;
            let id = control_id % PAGE_STRIDE;
            let event = (w.0 >> 16) as u32;
            match id {
                BUTTON_COLOR..=HINT_TEXT if event == EN_SETFOCUS => {
                    set_color_target(hwnd, id - BUTTON_COLOR)
                }
                BUTTON_COLOR..=HINT_TEXT if event == EN_CHANGE => refresh_color_picker(hwnd),
                id if (COLOR_PREVIEW_FIRST..COLOR_PREVIEW_FIRST + COLOR_FIELDS.len())
                    .contains(&id) =>
                {
                    set_color_target(hwnd, id - COLOR_PREVIEW_FIRST)
                }
                id if (COLOR_SWATCH_FIRST..COLOR_SWATCH_FIRST + COLOR_SCHEMES.len())
                    .contains(&id) =>
                {
                    let field = color_target(hwnd);
                    set_edit_color(hwnd, field, COLOR_SCHEMES[id - COLOR_SWATCH_FIRST][field]);
                }
                COLOR_MORE => choose_custom_color(hwnd),
                RANDOM_COLORS => randomize_colors(hwnd),
                id if id >= EDIT_FRAME_FIRST => {
                    if let Ok(edit) = settings_item(hwnd, control_id - EDIT_FRAME_FIRST) {
                        let _ = SetFocus(Some(edit));
                    }
                }
                OPEN_CLOUD_FOLDERS => show_settings_page(hwnd, SettingsPage::CloudFolders),
                OPEN_MESSAGING => show_settings_page(hwnd, SettingsPage::Messaging),
                id if event == BN_CLICKED
                    && (MESSAGE_CONNECT..MESSAGE_CONNECT + 2).contains(&id) =>
                {
                    post_owner(
                        hwnd,
                        crate::MESSAGING_CONNECT,
                        (id - MESSAGE_CONNECT) as isize,
                    )
                }
                id if event == BN_CLICKED && (MESSAGE_SYNC..MESSAGE_SYNC + 2).contains(&id) => {
                    post_owner(hwnd, crate::MESSAGING_SYNC, (id - MESSAGE_SYNC) as isize)
                }
                INFO_REFRESH => post_owner(hwnd, FILE_INDEX_INFO, 0),
                id if event == BN_CLICKED
                    && (INFO_SYNC_NOW..INFO_SYNC_NOW + IndexSource::ALL.len()).contains(&id) =>
                {
                    post_owner(
                        hwnd,
                        crate::SYNC_INDEX_SOURCE,
                        (id - INFO_SYNC_NOW) as isize,
                    );
                }
                id if (CLOUD_BROWSE..CLOUD_BROWSE + Provider::ALL.len()).contains(&id) => {
                    let edit = SettingsPage::CloudFolders.id(CLOUD_PATH + id - CLOUD_BROWSE);
                    if let Some(path) = pick_local_folder(hwnd)
                        && let Ok(edit) = GetDlgItem(Some(hwnd), edit as i32)
                    {
                        set_text(edit, &path.to_string_lossy());
                    }
                }
                LIST_INBOXES => post_owner(hwnd, OUTLOOK_INBOXES, 0),
                CONNECT_GMAIL => post_owner(
                    hwnd,
                    if crate::gmail::connected() {
                        GMAIL_DISCONNECT
                    } else {
                        GMAIL_CONNECT
                    },
                    0,
                ),
                EMAIL_ACCOUNTS | BACK_TO_EMAIL => {
                    show_settings_page(hwnd, SettingsPage::EmailAccounts);
                    if let Ok(control) =
                        settings_item(hwnd, SettingsPage::EmailAccounts.id(OUTLOOK_SEARCH))
                    {
                        let _ = SetFocus(Some(control));
                    }
                }
                MICROSOFT_ACCOUNT if crate::microsoft_mail::connected() => {
                    post_owner(hwnd, MICROSOFT_DISCONNECT, 0)
                }
                MICROSOFT_ACCOUNT if indexer_core::builtin::microsoft().is_some() => {
                    post_owner(hwnd, MICROSOFT_CONNECT, 0)
                }
                MICROSOFT_ACCOUNT => {
                    show_settings_page(hwnd, SettingsPage::MicrosoftSetup);
                    if let Ok(control) = GetDlgItem(
                        Some(hwnd),
                        SettingsPage::MicrosoftSetup.id(MICROSOFT_CLIENT) as i32,
                    ) {
                        let _ = SetFocus(Some(control));
                    }
                }
                CONNECT_MICROSOFT => post_owner(hwnd, MICROSOFT_CONNECT, 0),
                OUTLOOK_ALL_FOLDERS => {
                    if let (Ok(all), Ok(subfolders)) = (
                        settings_item(hwnd, SettingsPage::EmailAccounts.id(OUTLOOK_ALL_FOLDERS)),
                        settings_item(hwnd, SettingsPage::EmailAccounts.id(OUTLOOK_SUBFOLDERS)),
                    ) {
                        let _ = EnableWindow(subfolders, !checked(all));
                    }
                }
                SAVE => post_owner(hwnd, SAVE_SETTINGS, 0),
                SHORTCUTS => post_owner(hwnd, OPEN_SHORTCUTS, 0),
                id if (NAV_FIRST..NAV_FIRST + SettingsPage::ALL.len()).contains(&id) => {
                    show_settings_page(hwnd, SettingsPage::ALL[id - NAV_FIRST].0);
                }
                CLOSE => {
                    let _ = DestroyWindow(hwnd);
                }
                PRESET_QWERTY | PRESET_AZERTY | PRESET_QWERTZ => {
                    let (alphabet, preview) = match id {
                        PRESET_AZERTY => (
                            "QSDFGHJKLM AZERTYUIOPWXCVBN".replace(' ', ""),
                            "A Z E R T Y U I O P\nQ S D F G H J K L M\n  W X C V B N",
                        ),
                        PRESET_QWERTZ => (
                            "ASDFGHJKLQWERTZUIOPYXCVBNM".to_owned(),
                            "Q W E R T Z U I O P\nA S D F G H J K L\n  Y X C V B N M",
                        ),
                        _ => (
                            "ASDFGHJKLQWERTYUIOPZXCVBNM".to_owned(),
                            "Q W E R T Y U I O P\nA S D F G H J K L\n  Z X C V B N M",
                        ),
                    };
                    if let Ok(field) =
                        GetDlgItem(Some(hwnd), SettingsPage::Keyboard.id(ALPHABET) as i32)
                    {
                        set_text(field, &alphabet);
                    }
                    if let Ok(view) =
                        GetDlgItem(Some(hwnd), SettingsPage::Layout.id(PRESET_PREVIEW) as i32)
                    {
                        set_text(view, preview);
                    }
                    if let Ok(status) = GetDlgItem(Some(hwnd), STATUS as i32) {
                        set_text(status, "Layout selected. Save to apply.");
                    }
                }
                DEFAULTS => {
                    fill_settings(hwnd, &Config::default());
                    if let Ok(status) = GetDlgItem(Some(hwnd), STATUS as i32) {
                        set_text(status, "Defaults loaded. Save to apply.");
                    }
                }
                IMPORT_YAML | EXPORT_YAML => {
                    let save = id == EXPORT_YAML;
                    if let Some(path) = profile_path(hwnd, save)
                        && let Ok(owner) = GetWindow(hwnd, GW_OWNER)
                    {
                        PROFILE_PATH.replace(Some(path));
                        SendMessageW(
                            owner,
                            if save { PROFILE_EXPORT } else { PROFILE_IMPORT },
                            Some(WPARAM(hwnd.0 as usize)),
                            None,
                        );
                        PROFILE_PATH.take();
                    }
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_CTLCOLOREDIT | WM_CTLCOLORSTATIC | WM_CTLCOLORLISTBOX => {
            let id = GetDlgCtrlID(HWND(l.0 as *mut _)).max(0) as usize % PAGE_STRIDE;
            let color = if id == STATUS {
                TextStyle::Status
            } else if matches!(
                id,
                HELP | OUTLOOK_SETUP_COUNT | INFO_LAST_SYNC | INFO_SYNC_MESSAGE
            ) || (MESSAGE_STATUS..MESSAGE_STORAGE + crate::messaging::Source::ALL.len())
                .contains(&id)
                || (INFO_SOURCE_SYNC..INFO_SOURCE_SYNC + IndexSource::ALL.len()).contains(&id)
            {
                TextStyle::Muted
            } else {
                TextStyle::Normal
            };
            window_message(hwnd, msg, w, l, color, false)
        }
        WM_DRAWITEM if l.0 != 0 => {
            draw_settings_button(hwnd, &*(l.0 as *const DRAWITEMSTRUCT));
            LRESULT(1)
        }
        _ => window_message(hwnd, msg, w, l, TextStyle::Normal, false),
    }
}
unsafe fn draw_settings_button(window: HWND, item: &DRAWITEMSTRUCT) {
    let id = item.CtlID as usize;
    let control = id % PAGE_STRIDE;
    if control >= EDIT_FRAME_FIRST {
        draw_edit_frame(item);
        return;
    }
    if id / PAGE_STRIDE == SettingsPage::Appearance as usize {
        let selected = color_target(window);
        if (COLOR_SWATCH_FIRST..COLOR_SWATCH_FIRST + COLOR_SCHEMES.len()).contains(&control) {
            let color = COLOR_SCHEMES[control - COLOR_SWATCH_FIRST][selected];
            draw_color_swatch(
                item,
                Some(color),
                edit_color(window, selected) == Some(color),
            );
            return;
        }
        if (COLOR_PREVIEW_FIRST..COLOR_PREVIEW_FIRST + COLOR_FIELDS.len()).contains(&control) {
            let field = control - COLOR_PREVIEW_FIRST;
            draw_color_swatch(item, edit_color(window, field), field == selected);
            return;
        }
    }
    let primary = id == SAVE;
    let navigation = (NAV_FIRST..NAV_FIRST + SettingsPage::ALL.len()).contains(&id);
    let page = SettingsPage::from_window_value(GetWindowLongPtrW(window, GWLP_USERDATA));
    let selected = if page == SettingsPage::MicrosoftSetup {
        SettingsPage::EmailAccounts
    } else {
        page
    };
    let active_page = navigation && selected == SettingsPage::ALL[id - NAV_FIRST].0;
    let active_parent = navigation
        && SettingsPage::ALL[id - NAV_FIRST].0 == SettingsPage::Search
        && page.in_search();
    let caption = read_text(item.hwndItem);
    let icon = match control {
        LIST_INBOXES => Some(OUTLOOK_ACCOUNT_ICON),
        CONNECT_GMAIL if caption.starts_with("Sign in") => Some(GOOGLE_ACCOUNT_ICON),
        MICROSOFT_ACCOUNT if caption.starts_with("Sign in") => Some(MICROSOFT_ACCOUNT_ICON),
        CONNECT_MICROSOFT => Some(MICROSOFT_ACCOUNT_ICON),
        _ => None,
    };
    crate::ui::draw_button(
        window,
        item,
        ButtonStyle {
            primary,
            navigation,
            active_page,
            active_parent,
            icon,
            wide_icon: icon == Some(GOOGLE_ACCOUNT_ICON),
            symbol: (INFO_SYNC_NOW..INFO_SYNC_NOW + IndexSource::ALL.len())
                .contains(&control)
                .then_some(SYNC_MASK),
        },
    );
}
unsafe fn draw_color_swatch(item: &DRAWITEMSTRUCT, color: Option<u32>, selected: bool) {
    let palette = palette();
    let edge = CreateSolidBrush(if selected {
        palette.text
    } else {
        palette.border
    });
    FillRect(item.hDC, &item.rcItem, edge);
    let _ = DeleteObject(edge.into());
    let mut swatch = item.rcItem;
    let inset = if selected { 2 } else { 1 };
    let _ = InflateRect(&mut swatch, -inset, -inset);
    let fill =
        CreateSolidBrush(color.map_or(palette.field, |color| COLORREF(color.swap_bytes() >> 8)));
    FillRect(item.hDC, &swatch, fill);
    let _ = DeleteObject(fill.into());
    if item.itemState.0 & ODS_FOCUS.0 != 0 {
        let _ = InflateRect(&mut swatch, -2, -2);
        let _ = DrawFocusRect(item.hDC, &swatch);
    }
}

unsafe fn profile_path(owner: HWND, save: bool) -> Option<PathBuf> {
    let mut file = vec![0u16; 32768];
    if save {
        let default = wide("indexer.yml");
        file[..default.len()].copy_from_slice(&default);
    }
    let filter = wide("YAML files\0*.yml;*.yaml\0");
    let mut dialog = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrFile: PWSTR(file.as_mut_ptr()),
        nMaxFile: file.len() as u32,
        lpstrDefExt: w!("yml"),
        Flags: OFN_EXPLORER
            | OFN_PATHMUSTEXIST
            | OFN_NOCHANGEDIR
            | if save {
                OFN_OVERWRITEPROMPT
            } else {
                OFN_FILEMUSTEXIST
            },
        ..Default::default()
    };
    let selected = if save {
        GetSaveFileNameW(&mut dialog)
    } else {
        GetOpenFileNameW(&mut dialog)
    };
    selected.as_bool().then(|| {
        let end = file.iter().position(|&c| c == 0).unwrap_or(file.len());
        PathBuf::from(std::ffi::OsString::from_wide(&file[..end]))
    })
}

pub unsafe fn gmail_client_path(owner: HWND) -> Option<PathBuf> {
    let mut file = vec![0u16; 32768];
    let filter = wide("Google OAuth client JSON\0*.json\0");
    let mut dialog = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrTitle: w!("Select a Google OAuth Desktop client"),
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrFile: PWSTR(file.as_mut_ptr()),
        nMaxFile: file.len() as u32,
        Flags: OFN_EXPLORER | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR | OFN_FILEMUSTEXIST,
        ..Default::default()
    };
    GetOpenFileNameW(&mut dialog).as_bool().then(|| {
        let end = file.iter().position(|&c| c == 0).unwrap_or(file.len());
        PathBuf::from(std::ffi::OsString::from_wide(&file[..end]))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{ACCENT_DARK, luminance};
    #[test]
    fn sign_in_status_rows_leave_room_for_the_entire_button() {
        for ([_, y, _, height], [_, status_top, _, status_height]) in [
            (GOOGLE_ACTION_RECT, GOOGLE_STATUS_RECT),
            (MICROSOFT_ACTION_RECT, MICROSOFT_STATUS_RECT),
        ] {
            assert!(status_top - y - height >= 4);
            assert!(status_top + status_height <= EMAIL_TOP + EMAIL_CONTENT_HEIGHT);
        }
    }

    #[test]
    fn settings_menu_scroll_keeps_the_selected_submenu_reachable() {
        assert_eq!(settings_menu_offset(6, 3, 0, None, Some(3)), 1);
        assert_eq!(settings_menu_offset(6, 3, 0, Some(9), Some(3)), 3);
        assert_eq!(settings_menu_offset(5, 3, 3, None, Some(1)), 1);
        assert_eq!(settings_menu_offset(6, 8, 2, None, Some(3)), 0);
        assert!(SettingsPage::MicrosoftSetup.in_search());
        assert!(!SettingsPage::Profiles.in_search());
    }

    #[test]
    fn randomized_palettes_keep_button_and_hint_text_readable() {
        let button_text = luminance(ACCENT_DARK.0.swap_bytes() >> 8);
        for [button, hint, text] in COLOR_SCHEMES {
            assert!((luminance(button) + 0.05) / (button_text + 0.05) >= 4.5);
            assert!((luminance(hint) + 0.05) / (luminance(text) + 0.05) >= 4.5);
        }
    }
}
