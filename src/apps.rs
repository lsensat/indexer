use crate::{
    config::{AppShortcut, InstalledApp, valid_web_address},
    overlay::wide,
};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};
use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE, HWND, LPARAM},
        Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute},
        Storage::{
            EnhancedStorage::{PKEY_AppUserModel_ID, PKEY_Link_TargetParsingPath},
            Packaging::Appx::GetApplicationUserModelId,
        },
        System::{
            Com::{
                StructuredStorage::{PropVariantClear, PropVariantToStringAlloc},
                *,
            },
            Threading::{
                GetCurrentProcessId, OpenProcess, PROCESS_NAME_WIN32,
                PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
            },
        },
        UI::{
            Input::KeyboardAndMouse::*,
            Shell::{
                PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow},
                *,
            },
            WindowsAndMessaging::*,
        },
    },
    core::{BOOL, Interface, PCWSTR, PWSTR, w},
};

#[derive(Clone, Default)]
struct Identity {
    exe: Option<String>,
    process_app_id: Option<String>,
    window_app_id: Option<String>,
}

pub struct AppGroup {
    pub window: HWND,
    identity: Identity,
    key: String,
}

pub unsafe fn running(current: HWND) -> Vec<AppGroup> {
    let mut windows = Vec::<HWND>::new();
    let _ = EnumWindows(
        Some(collect_window),
        LPARAM((&mut windows as *mut Vec<HWND>) as isize),
    );
    let own_pid = GetCurrentProcessId();
    let active_owner = GetAncestor(current, GA_ROOTOWNER);
    let mut processes = HashMap::new();
    let mut index = HashMap::new();
    let mut groups: Vec<AppGroup> = Vec::new();
    for window in windows {
        let mut pid = 0;
        GetWindowThreadProcessId(window, Some(&mut pid));
        if pid == 0 || pid == own_pid {
            continue;
        }
        let mut identity = processes
            .entry(pid)
            .or_insert_with(|| process_identity(pid))
            .clone();
        identity.window_app_id = SHGetPropertyStoreForWindow::<IPropertyStore>(window)
            .ok()
            .and_then(|store| app_id(&store));
        let preferred = if window == current || window == active_owner {
            current
        } else if !IsWindowEnabled(window).as_bool() {
            let popup = GetLastActivePopup(window);
            if IsWindowVisible(popup).as_bool() {
                popup
            } else {
                window
            }
        } else {
            window
        };
        let key = identity.group_key(pid, window);
        if let Some(&position) = index.get(&key) {
            if preferred == current {
                groups[position] = AppGroup {
                    window: preferred,
                    identity,
                    key,
                };
            }
        } else {
            index.insert(key.clone(), groups.len());
            groups.push(AppGroup {
                window: preferred,
                identity,
                key,
            });
        }
    }
    groups
}

pub enum BrowserSearch {
    Sent,
    Starting(String),
}

fn supported_browser(path: &str) -> bool {
    Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            matches!(
                name.to_ascii_lowercase().as_str(),
                "chrome.exe"
                    | "msedge.exe"
                    | "brave.exe"
                    | "firefox.exe"
                    | "opera.exe"
                    | "vivaldi.exe"
                    | "waterfox.exe"
            )
        })
}

fn default_browser() -> std::result::Result<String, &'static str> {
    let mut buffer = vec![0u16; 32768];
    let mut size = buffer.len() as u32;
    unsafe {
        AssocQueryStringW(
            ASSOCF_IS_PROTOCOL,
            ASSOCSTR_EXECUTABLE,
            w!("https"),
            w!("open"),
            Some(PWSTR(buffer.as_mut_ptr())),
            &mut size,
        )
        .ok()
        .map_err(|_| "Windows could not find a default browser.")?;
    }
    let path = utf16(&buffer);
    if path.is_empty() {
        return Err("Windows could not find a default browser.");
    }
    if !supported_browser(&path) {
        return Err("Indexer does not recognize this default browser's search shortcut.");
    }
    Ok(path)
}

pub unsafe fn search_browser(
    owner: HWND,
    anchor: HWND,
    query: &str,
) -> std::result::Result<BrowserSearch, &'static str> {
    if query.is_empty() || query.chars().any(char::is_control) {
        return Err("Enter a web search query.");
    }
    let browser = |group: &AppGroup| {
        group.identity.exe.as_deref().is_some_and(supported_browser)
            && IsWindowEnabled(group.window).as_bool()
    };
    let windows = running(anchor);
    let target = windows
        .iter()
        .find(|group| group.window == anchor && browser(group))
        .or_else(|| windows.iter().find(|group| browser(group)))
        .map(|group| group.window);
    if let Some(target) = target {
        send_browser_search(target, query)?;
        return Ok(BrowserSearch::Sent);
    }
    let path = default_browser()?;
    if !shell_open(owner, &path) {
        return Err("Windows could not open the default browser.");
    }
    Ok(BrowserSearch::Starting(normalized_path(&path)))
}

pub unsafe fn browser_is_ready(window: HWND, executable: &str) -> bool {
    if window.is_invalid()
        || !IsWindowVisible(window).as_bool()
        || !IsWindowEnabled(window).as_bool()
        || IsIconic(window).as_bool()
    {
        return false;
    }
    let mut class = [0u16; 96];
    GetClassNameW(window, &mut class);
    if !matches!(
        utf16(&class).as_str(),
        "Chrome_WidgetWin_1" | "MozillaWindowClass"
    ) {
        return false;
    }
    let mut pid = 0;
    GetWindowThreadProcessId(window, Some(&mut pid));
    pid != 0 && process_identity(pid).exe.as_deref() == Some(executable)
}

pub unsafe fn send_browser_search(
    target: HWND,
    query: &str,
) -> std::result::Result<(), &'static str> {
    if [VK_CONTROL, VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN]
        .into_iter()
        .any(|key| GetAsyncKeyState(i32::from(key.0)) < 0)
    {
        return Err("Release modifier keys and press Enter to search.");
    }
    if IsIconic(target).as_bool() {
        let _ = ShowWindow(target, SW_RESTORE);
    }
    if !SetForegroundWindow(target).as_bool() || GetForegroundWindow() != target {
        return Err("Windows could not focus the browser.");
    }
    let input = |key, scan, flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: key,
                wScan: scan,
                dwFlags: flags,
                ..Default::default()
            },
        },
    };
    let down = KEYBD_EVENT_FLAGS(0);
    let mut keys = vec![
        input(VK_CONTROL, 0, down),
        input(VK_T, 0, down),
        input(VK_T, 0, KEYEVENTF_KEYUP),
        input(VK_K, 0, down),
        input(VK_K, 0, KEYEVENTF_KEYUP),
        input(VK_CONTROL, 0, KEYEVENTF_KEYUP),
    ];
    for unit in query.encode_utf16() {
        keys.push(input(VIRTUAL_KEY(0), unit, KEYEVENTF_UNICODE));
        keys.push(input(
            VIRTUAL_KEY(0),
            unit,
            KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
        ));
    }
    keys.push(input(VK_RETURN, 0, down));
    keys.push(input(VK_RETURN, 0, KEYEVENTF_KEYUP));
    if GetForegroundWindow() != target
        || SendInput(&keys, std::mem::size_of::<INPUT>() as i32) != keys.len() as u32
    {
        return Err("Windows could not send the search to the browser.");
    }
    Ok(())
}

impl Identity {
    fn group_key(&self, pid: u32, window: HWND) -> String {
        let hosted = self
            .exe
            .as_deref()
            .is_some_and(|exe| exe.ends_with("\\applicationframehost.exe"));
        if let Some(id) = self
            .process_app_id
            .as_ref()
            .or_else(|| hosted.then_some(self.window_app_id.as_ref()).flatten())
        {
            return format!("app:{id}");
        }
        if hosted {
            return format!("host:{:?}", window.0);
        }
        self.exe
            .as_ref()
            .map(|exe| format!("exe:{exe}"))
            .or_else(|| self.window_app_id.as_ref().map(|id| format!("app:{id}")))
            .unwrap_or_else(|| format!("pid:{pid}"))
    }
}

pub fn update_order(previous: &mut Vec<AppGroup>, latest: Vec<AppGroup>) {
    let mut latest: Vec<_> = latest.into_iter().map(Some).collect();
    let mut ordered = Vec::new();
    for prior in &*previous {
        if let Some(candidate) = latest
            .iter_mut()
            .find(|group| group.as_ref().is_some_and(|group| group.key == prior.key))
        {
            ordered.push(candidate.take().unwrap());
        }
    }
    ordered.extend(latest.into_iter().flatten());
    *previous = ordered;
}

pub unsafe fn follow_taskbar(groups: &mut Vec<AppGroup>, slots: &[crate::taskbar::Slot]) {
    if slots.is_empty() || groups.len() < 2 {
        return;
    }
    let titles: Vec<_> = groups
        .iter()
        .map(|group| {
            let mut title = [0u16; 512];
            let n = GetWindowTextW(group.window, &mut title).max(0) as usize;
            String::from_utf16_lossy(&title[..n]).to_lowercase()
        })
        .collect();
    let mut position = vec![usize::MAX; groups.len()];
    for (slot_index, slot) in slots.iter().enumerate() {
        if let Some((index, _)) = groups
            .iter()
            .enumerate()
            .filter(|(i, _)| position[*i] == usize::MAX)
            .filter_map(|(i, group)| {
                slot_score(slot, &group.identity, &titles[i]).map(|score| (i, score))
            })
            .max_by_key(|&(_, score)| score)
        {
            position[index] = slot_index;
        }
    }
    let mut ordered: Vec<_> = groups.drain(..).zip(position).collect();
    ordered.sort_by_key(|(_, index)| *index);
    groups.extend(ordered.into_iter().map(|(group, _)| group));
}

fn slot_score(slot: &crate::taskbar::Slot, identity: &Identity, title: &str) -> Option<u8> {
    if !slot.id.is_empty()
        && [&identity.window_app_id, &identity.process_app_id]
            .into_iter()
            .flatten()
            .any(|id| slot.id.eq_ignore_ascii_case(id))
    {
        return Some(100);
    }
    let exe = identity
        .exe
        .as_ref()
        .and_then(|path| Path::new(path).file_stem())
        .and_then(|stem| stem.to_str());
    if let Some(exe) = exe {
        if slot.id.ends_with(&format!("\\{exe}.exe")) || slot.id == format!("{exe}.exe") {
            return Some(95);
        }
        if contains_word(&slot.id, exe) {
            return Some(90);
        }
        if contains_word(&slot.name, exe) {
            return Some(70);
        }
        let aliases: &[&str] = match exe {
            "explorer" => &["file explorer", "explorador de archivos"],
            "winword" => &["word"],
            "msedge" => &["microsoft edge"],
            "olk" => &["outlook"],
            "ms-teams" => &["teams"],
            "onenoteim" => &["onenote"],
            "snippingtool" => &["snipping tool", "recortes"],
            _ => &[],
        };
        if aliases
            .iter()
            .any(|alias| contains_word(&slot.name, alias) || contains_word(&slot.id, alias))
        {
            return Some(65);
        }
    }
    if title.len() >= 4
        && (slot.name == title
            || (slot.name.starts_with(title)
                && slot.name[title.len()..].starts_with([' ', ',', '–', '-', '—'])))
    {
        return Some(60);
    }
    None
}

fn contains_word(text: &str, word: &str) -> bool {
    !word.is_empty()
        && text.match_indices(word).any(|(index, _)| {
            text[..index]
                .chars()
                .next_back()
                .is_none_or(|c| !c.is_alphanumeric())
                && text[index + word.len()..]
                    .chars()
                    .next()
                    .is_none_or(|c| !c.is_alphanumeric())
        })
}

unsafe extern "system" fn collect_window(window: HWND, data: LPARAM) -> BOOL {
    let styles = GetWindowLongPtrW(window, GWL_EXSTYLE) as u32;
    if !IsWindowVisible(window).as_bool()
        || GetWindowTextLengthW(window) == 0
        || styles & WS_EX_TOOLWINDOW.0 != 0
        || (styles & WS_EX_APPWINDOW.0 == 0 && GetWindow(window, GW_OWNER).is_ok())
    {
        return BOOL(1);
    }
    let mut class = [0u16; 128];
    let len = GetClassNameW(window, &mut class).max(0) as usize;
    if matches!(
        String::from_utf16_lossy(&class[..len]).as_str(),
        "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
    ) {
        return BOOL(1);
    }
    let mut cloaked = 0u32;
    let _ = DwmGetWindowAttribute(window, DWMWA_CLOAKED, (&mut cloaked as *mut u32).cast(), 4);
    if cloaked == 0 {
        let windows = &mut *(data.0 as *mut Vec<HWND>);
        windows.push(window);
    }
    BOOL(1)
}

unsafe fn process_identity(pid: u32) -> Identity {
    let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
        return Identity::default();
    };
    let mut image = vec![0u16; 32768];
    let mut length = image.len() as u32;
    let exe = QueryFullProcessImageNameW(
        handle,
        PROCESS_NAME_WIN32,
        PWSTR(image.as_mut_ptr()),
        &mut length,
    )
    .ok()
    .map(|_| normalized_path(&String::from_utf16_lossy(&image[..length as usize])));
    let process_app_id = package_app_id(handle);
    let _ = CloseHandle(handle);
    Identity {
        exe,
        process_app_id,
        window_app_id: None,
    }
}

unsafe fn package_app_id(handle: HANDLE) -> Option<String> {
    let mut buf = [0u16; 512];
    let mut length = buf.len() as u32;
    if GetApplicationUserModelId(handle, &mut length, Some(PWSTR(buf.as_mut_ptr()))).0 != 0 {
        return None;
    }
    let id = utf16(&buf);
    (!id.is_empty()).then(|| id.to_lowercase())
}

unsafe fn app_id(store: &IPropertyStore) -> Option<String> {
    let mut value = store.GetValue(&PKEY_AppUserModel_ID).ok()?;
    let ptr = PropVariantToStringAlloc(&value).ok();
    let _ = PropVariantClear(&mut value);
    let ptr = ptr?;
    let text = ptr.to_string().ok();
    CoTaskMemFree(Some(ptr.0.cast()));
    text.filter(|id| !id.is_empty()).map(|id| id.to_lowercase())
}

pub fn shortcut_kind(path: &str) -> Option<bool> {
    let path = Path::new(path);
    if !path.is_absolute() {
        return None;
    }
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "exe" => Some(false),
        "lnk" => Some(true),
        _ => None,
    }
}

pub unsafe fn find_shortcut(shortcut: &AppShortcut, current: HWND) -> Option<HWND> {
    let (exe, app_id) = match shortcut {
        AppShortcut::Website { .. } => return None,
        AppShortcut::Path(path) if shortcut_kind(path)? => link_identity(path),
        AppShortcut::Path(path) => (Some(normalized_path(path)), None),
        AppShortcut::Installed(app) => (
            app.executable.as_ref().map(|path| normalized_path(path)),
            Some(app.id.to_lowercase()),
        ),
    };
    let groups = running(current);
    groups
        .iter()
        .find(|group| {
            app_id.as_ref().is_some_and(|id| {
                group.identity.process_app_id.as_ref() == Some(id)
                    || group.identity.window_app_id.as_ref() == Some(id)
            })
        })
        .or_else(|| {
            groups
                .iter()
                .find(|group| exe.is_some() && group.identity.exe == exe)
        })
        .map(|group| group.window)
}

unsafe fn link_identity(path: &str) -> (Option<String>, Option<String>) {
    let Ok(link) = CoCreateInstance::<_, IShellLinkW>(&ShellLink, None, CLSCTX_INPROC_SERVER)
    else {
        return (None, None);
    };
    let Ok(file) = link.cast::<IPersistFile>() else {
        return (None, None);
    };
    if file.Load(PCWSTR(wide(path).as_ptr()), STGM_READ).is_err() {
        return (None, None);
    }
    let mut target = vec![0u16; 32768];
    let exe = link
        .GetPath(&mut target, std::ptr::null_mut(), 0)
        .ok()
        .map(|_| utf16(&target))
        .filter(|path| shortcut_kind(path) == Some(false))
        .map(|path| normalized_path(&path));
    let id = link
        .cast::<IPropertyStore>()
        .ok()
        .and_then(|properties| app_id(&properties));
    (exe, id)
}

pub unsafe fn launch(owner: HWND, shortcut: &AppShortcut) -> bool {
    match shortcut {
        AppShortcut::Path(path) if shortcut_kind(path).is_some() => shell_open(owner, path),
        AppShortcut::Website { url } if valid_web_address(url) => shell_open(owner, url),
        AppShortcut::Installed(app) if valid_id(&app.id) => {
            shell_open(owner, &format!("shell:AppsFolder\\{}", app.id))
                || app
                    .executable
                    .as_ref()
                    .is_some_and(|exe| shortcut_kind(exe) == Some(false) && shell_open(owner, exe))
        }
        _ => false,
    }
}

pub unsafe fn shell_open(owner: HWND, path: &str) -> bool {
    ShellExecuteW(
        Some(owner),
        w!("open"),
        PCWSTR(wide(path).as_ptr()),
        None,
        None,
        SW_SHOWNORMAL,
    )
    .0 as isize
        > 32
}

pub fn spark_mail_app(app: &InstalledApp) -> bool {
    let name = app.name.to_ascii_lowercase();
    let id = app.id.to_ascii_lowercase();
    name == "spark"
        || name.starts_with("spark mail")
        || name.starts_with("spark desktop")
        || id.contains("sparkmail")
        || id.contains("readdlespark")
}

pub fn outlook_mail_app(app: &InstalledApp) -> bool {
    let name = app.name.to_ascii_lowercase();
    let id = app.id.to_ascii_lowercase();
    name.contains("outlook") || id.contains("outlook")
}

pub fn classic_outlook_mail_app(app: &InstalledApp) -> bool {
    let name = app.name.to_ascii_lowercase();
    let id = app.id.to_ascii_lowercase();
    outlook_mail_app(app)
        && !id.contains("outlookforwindows")
        && !name.contains("(new)")
        && !name.contains("(nuevo)")
        && !app
            .executable
            .as_ref()
            .is_some_and(|path| path.to_ascii_lowercase().ends_with("\\olk.exe"))
}

pub fn known_mail_app(app: &InstalledApp) -> bool {
    let name = app.name.to_ascii_lowercase();
    spark_mail_app(app)
        || outlook_mail_app(app)
        || [
            "thunderbird",
            "mailbird",
            "em client",
            "mailspring",
            "betterbird",
            "bluemail",
            "postbox",
            "claws mail",
            "the bat!",
            "canary mail",
            "superhuman",
        ]
        .iter()
        .any(|client| name.contains(client))
}

pub unsafe fn installed() -> windows::core::Result<Vec<InstalledApp>> {
    let folder: IShellItem = SHGetKnownFolderItem(&FOLDERID_AppsFolder, KNOWN_FOLDER_FLAG(0), None)
        .or_else(|_| SHCreateItemFromParsingName(w!("shell:AppsFolder"), None))?;
    let items: IEnumShellItems = folder.BindToHandler(None, &BHID_EnumItems)?;
    let mut apps = Vec::new();
    let mut ids = HashSet::new();
    while let Some(item) = next_item(&items)? {
        let Some(name) = item
            .GetDisplayName(SIGDN_NORMALDISPLAY)
            .ok()
            .and_then(|ptr| owned_string(ptr))
        else {
            continue;
        };
        let properties = item.cast::<IShellItem2>().ok();
        let property = |key| {
            properties
                .as_ref()
                .and_then(|properties| properties.GetString(key).ok())
                .and_then(|ptr| owned_string(ptr))
        };
        let id = property(&PKEY_AppUserModel_ID).or_else(|| {
            item.GetDisplayName(SIGDN_PARENTRELATIVEPARSING)
                .ok()
                .and_then(|ptr| owned_string(ptr))
        });
        let Some(id) = id.filter(|id| valid_id(id) && ids.insert(id.to_lowercase())) else {
            continue;
        };
        let executable =
            property(&PKEY_Link_TargetParsingPath).and_then(|path| resolved_exe(&path));
        apps.push(InstalledApp {
            name,
            id,
            executable,
        });
    }
    apps.sort_by_cached_key(|app| app.name.to_lowercase());
    Ok(apps)
}

unsafe fn next_item(items: &IEnumShellItems) -> windows::core::Result<Option<IShellItem>> {
    let mut item = [None];
    items.Next(&mut item, None)?;
    Ok(item[0].take())
}

pub unsafe fn complete_installed(mut app: InstalledApp) -> InstalledApp {
    if app.executable.is_some() || app.id.contains('!') {
        return app;
    }
    let mut folders: Vec<_> = [&FOLDERID_Programs, &FOLDERID_CommonPrograms]
        .into_iter()
        .filter_map(|id| known_folder(id))
        .collect();
    let mut candidate = None;
    while let Some(folder) = folders.pop() {
        let Ok(entries) = std::fs::read_dir(folder) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_dir() && !kind.is_symlink() {
                folders.push(path);
            } else if shortcut_kind(&path.to_string_lossy()) == Some(true)
                && path
                    .file_stem()
                    .is_some_and(|name| name.to_string_lossy().eq_ignore_ascii_case(&app.name))
            {
                let (exe, id) = link_identity(&path.to_string_lossy());
                if id
                    .as_ref()
                    .is_some_and(|id| id.eq_ignore_ascii_case(&app.id))
                {
                    app.executable = exe;
                    return app;
                }
                if exe.is_some() {
                    candidate = exe;
                }
            }
        }
    }
    app.executable = candidate;
    app
}

pub unsafe fn known_folder(id: &windows::core::GUID) -> Option<PathBuf> {
    SHGetKnownFolderPath(id, KNOWN_FOLDER_FLAG(0), None)
        .ok()
        .and_then(|ptr| owned_string(ptr))
        .map(PathBuf::from)
}

unsafe fn owned_string(ptr: PWSTR) -> Option<String> {
    if ptr.0.is_null() {
        return None;
    }
    let value = ptr.to_string().ok();
    CoTaskMemFree(Some(ptr.0.cast()));
    value.filter(|value| !value.is_empty())
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 1024
        && !id.contains(['/', ':', '\0'])
        && id
            .split('\\')
            .all(|part| !part.is_empty() && part != "." && part != "..")
        && (!id.contains('\\') || id.starts_with('{'))
}

unsafe fn resolved_exe(path: &str) -> Option<String> {
    match shortcut_kind(path)? {
        false => Some(normalized_path(path)),
        true => link_identity(path).0,
    }
}

fn normalized_path(path: &str) -> String {
    let path = std::fs::canonicalize(path)
        .ok()
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_owned());
    let path = path.replace('/', "\\");
    path.strip_prefix(r"\\?\").unwrap_or(&path).to_lowercase()
}

fn utf16(data: &[u16]) -> String {
    String::from_utf16_lossy(&data[..data.iter().position(|&c| c == 0).unwrap_or(data.len())])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_absolute_programs_and_shortcuts_can_be_launched() {
        assert_eq!(shortcut_kind(r"C:\Apps\Tool.EXE"), Some(false));
        assert_eq!(shortcut_kind(r"C:\Apps\Tool.lnk"), Some(true));
        for path in ["tool.exe", r"C:\Apps\run.bat", r"C:\Apps\tool", ""] {
            assert_eq!(shortcut_kind(path), None, "{path}");
        }
    }

    #[test]
    fn app_ids_cannot_leave_the_apps_folder() {
        assert!(valid_id("Contoso.App_8wekyb3d8bbwe!App"));
        assert!(valid_id(
            r"{6D809377-6AF0-444B-8957-A3773F02200E}\App\app.exe"
        ));
        for id in ["", r"..\evil", "shell:startup", "a/b", r"folder\app"] {
            assert!(!valid_id(id), "{id}");
        }
    }
}
