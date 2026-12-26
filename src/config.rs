use crate::overlay::wide;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
};
use windows::Win32::{
    Storage::FileSystem::{MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW},
    System::Com::{CreateUri, Uri_CREATE_NO_IE_SETTINGS},
    UI::Input::KeyboardAndMouse::*,
};
use windows::core::PCWSTR;

#[derive(Clone, Debug, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct InstalledApp {
    pub name: String,
    pub id: String,
    #[serde(default)]
    pub executable: Option<String>,
}

#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
#[serde(untagged)]
pub enum AppShortcut {
    Path(String),
    Installed(InstalledApp),
    Website { url: String },
}

impl Default for AppShortcut {
    fn default() -> Self {
        Self::Path(String::new())
    }
}

impl AppShortcut {
    pub fn is_empty(&self) -> bool {
        matches!(self, Self::Path(path) if path.is_empty())
    }

    pub fn label(&self) -> &str {
        match self {
            Self::Path(path) => path,
            Self::Installed(app) => &app.name,
            Self::Website { url } => url,
        }
    }
}

pub fn valid_web_address(text: &str) -> bool {
    let Some((scheme, rest)) = text.split_once("://") else {
        return false;
    };
    if !(scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http"))
        || rest.is_empty()
        || rest.starts_with(['/', '?', '#'])
        || text.chars().any(|character| {
            character.is_whitespace() || character.is_control() || matches!(character, '\\' | '"')
        })
    {
        return false;
    }
    unsafe {
        CreateUri(PCWSTR(wide(text).as_ptr()), Uri_CREATE_NO_IE_SETTINGS, None)
            .and_then(|uri| uri.GetHost())
            .is_ok_and(|host| !host.is_empty())
    }
}

/// Current settings layout. Raise it when adding a one-time migration.
pub const VERSION: u32 = 1;

fn unversioned() -> u32 {
    0
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Layout version of the saved settings. Files written before it existed read as 0.
    #[serde(default = "unversioned")]
    pub version: u32,
    pub activate: String,
    pub direct_search: String,
    pub refresh: String,
    #[serde(default)]
    pub double_click: String,
    pub file_search: String,
    pub alphabet: String,
    pub previous_app: String,
    pub next_app: String,
    pub last_app: String,
    pub go_back: String,
    pub go_forward: String,
    pub show_menus: bool,
    pub show_window_buttons: bool,
    pub app_shortcuts: [AppShortcut; 10],
    pub appearance: Appearance,
    pub recent_file_days: u16,
    pub cloud_folders: crate::cloud_folders::Preferences,
    pub messaging: crate::messaging::Preferences,
    pub preferred_mail_app: Option<InstalledApp>,
    pub outlook_search: bool,
    pub outlook_inboxes: Vec<String>,
    pub outlook_subfolders: bool,
    pub outlook_all_folders: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: VERSION,
            activate: "Ctrl+Alt+J".into(),
            direct_search: "Ctrl+Space".into(),
            refresh: "F5".into(),
            double_click: "F2".into(),
            file_search: "Space".into(),
            alphabet: "ASDFGHJKLQWERTYUIOPZXCVBNM".into(),
            previous_app: "Shift+Left".into(),
            next_app: "Shift+Right".into(),
            last_app: "Off".into(),
            go_back: "Off".into(),
            go_forward: "Off".into(),
            show_menus: false,
            show_window_buttons: false,
            app_shortcuts: Default::default(),
            appearance: Appearance::default(),
            recent_file_days: 7,
            cloud_folders: Default::default(),
            messaging: Default::default(),
            preferred_mail_app: None,
            outlook_search: false,
            outlook_inboxes: Vec::new(),
            outlook_subfolders: false,
            outlook_all_folders: false,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OutlookScope {
    Inbox = 0,
    InboxTree = 1,
    Account = 2,
}

impl Config {
    pub fn outlook_scope(&self) -> OutlookScope {
        if self.outlook_all_folders {
            OutlookScope::Account
        } else if self.outlook_subfolders {
            OutlookScope::InboxTree
        } else {
            OutlookScope::Inbox
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    #[default]
    Dark,
    Light,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Appearance {
    pub theme: Theme,
    pub button_color: String,
    pub hint_background: String,
    pub hint_text: String,
    pub hint_size: i32,
    pub dim_percent: i32,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            theme: Theme::Dark,
            button_color: "#FF6A28".into(),
            hint_background: "#00D2FF".into(),
            hint_text: "#0F1420".into(),
            hint_size: 12,
            dim_percent: 47,
        }
    }
}

impl Appearance {
    fn validate(&mut self) -> Result<(), String> {
        for (color, label) in [
            (&mut self.button_color, "Button color"),
            (&mut self.hint_background, "Hint background"),
            (&mut self.hint_text, "Hint text color"),
        ] {
            let value = color.trim();
            if hex_color(value).is_none() {
                return Err(format!("{label} must use #RRGGBB."));
            }
            *color = value.to_ascii_uppercase();
        }
        if !(12..=22).contains(&self.hint_size) {
            return Err("Hint size must be between 12 and 22.".into());
        }
        if !(0..=90).contains(&self.dim_percent) {
            return Err("Overlay dimming must be between 0 and 90%.".into());
        }
        Ok(())
    }

    pub fn button_rgb(&self) -> u32 {
        hex_color(&self.button_color).unwrap_or(0xff6a28)
    }

    pub fn hint_rgb(&self) -> u32 {
        hex_color(&self.hint_background).unwrap_or(0x00d2ff)
    }

    pub fn hint_text_rgb(&self) -> u32 {
        hex_color(&self.hint_text).unwrap_or(0x0f1420)
    }
}

pub(crate) fn hex_color(value: &str) -> Option<u32> {
    let hex = value.strip_prefix('#')?;
    (hex.len() == 6 && hex.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .then(|| u32::from_str_radix(hex, 16).ok())
        .flatten()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Hotkey {
    pub modifiers: HOT_KEY_MODIFIERS,
    pub key: u32,
}

fn path() -> Result<PathBuf, String> {
    data_directory().map(|directory| directory.join("bindings.json"))
}

pub fn data_directory() -> Result<PathBuf, String> {
    std::env::var_os("LOCALAPPDATA")
        .map(|root| PathBuf::from(root).join("Keyhint"))
        .ok_or_else(|| "Windows could not locate your local app data folder.".to_owned())
}

pub fn load() -> Result<Config, String> {
    load_from(&path()?)
}

/// Reads the settings at `path`. A missing file means defaults. A file that cannot be
/// used is copied aside first, because the next save replaces it.
fn load_from(path: &Path) -> Result<Config, String> {
    let data = match fs::read_to_string(path) {
        Ok(data) => data,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Config::default()),
        Err(error) => return Err(unreadable(path, &error.to_string())),
    };
    decode_settings(&data).map_err(|error| unreadable(path, &error))
}

fn unreadable(path: &Path, reason: &str) -> String {
    let backup = path.with_extension("invalid.json");
    let kept = if fs::copy(path, &backup).is_ok() {
        " A copy was saved as bindings.invalid.json."
    } else {
        ""
    };
    format!("Could not read bindings.json.{kept} {reason}")
}

fn decode_settings(data: &str) -> Result<Config, String> {
    let mut config: Config = serde_json::from_str(data).map_err(|error| error.to_string())?;
    migrate(&mut config);
    config.validate()?;
    Ok(config)
}

/// Each step runs once: saving records the new version, so a value the user chooses
/// later is never rewritten.
fn migrate(config: &mut Config) {
    if config.version < 1 {
        if config
            .appearance
            .button_color
            .eq_ignore_ascii_case("#A5EDBD")
            && config
                .appearance
                .hint_background
                .eq_ignore_ascii_case("#A2F4BF")
            && config.appearance.hint_text.eq_ignore_ascii_case("#142420")
        {
            let appearance = Appearance::default();
            config.appearance.button_color = appearance.button_color;
            config.appearance.hint_background = appearance.hint_background;
            config.appearance.hint_text = appearance.hint_text;
        }
        if config.file_search.trim() == "/" {
            config.file_search = "Space".into();
        }
        if config.appearance.hint_size == 14 {
            config.appearance.hint_size = 12;
        }
        if config.previous_app == "Left" && config.next_app == "Right" {
            config.previous_app = "Shift+Left".into();
            config.next_app = "Shift+Right".into();
        }
    }
    config.version = VERSION;
}

/// Number shortcuts that would start a program from another computer.
pub fn network_shortcuts(shortcuts: &[AppShortcut]) -> usize {
    shortcuts
        .iter()
        .filter(|shortcut| {
            matches!(shortcut, AppShortcut::Path(path)
                if path.starts_with("\\\\") || path.starts_with("//"))
        })
        .count()
}

pub fn save(config: &Config) -> Result<(), String> {
    let data = serde_json::to_vec_pretty(config).map_err(|err| err.to_string())?;
    write_atomic(&path()?, &data)
}

pub fn write_atomic(path: &Path, data: &[u8]) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    if let Some(directory) = path
        .parent()
        .filter(|directory| !directory.as_os_str().is_empty())
    {
        fs::create_dir_all(directory).map_err(|err| err.to_string())?;
    }
    let pending = path.with_extension("tmp");
    fs::write(&pending, data).map_err(|err| err.to_string())?;
    let from: Vec<_> = pending.as_os_str().encode_wide().chain([0]).collect();
    let to: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    unsafe {
        MoveFileExW(
            PCWSTR(from.as_ptr()),
            PCWSTR(to.as_ptr()),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    }
    .map_err(|err| err.to_string())
}

pub fn export_yaml(path: &Path, config: &Config) -> Result<(), String> {
    let yaml = serde_yaml_ng::to_string(config).map_err(|error| error.to_string())?;
    fs::write(path, yaml).map_err(|error| format!("Could not write the YAML profile. {error}"))
}

pub fn import_yaml(path: &Path) -> Result<Config, String> {
    const LIMIT: usize = 1024 * 1024;
    let mut contents = Vec::new();
    fs::File::open(path)
        .and_then(|file| file.take((LIMIT + 1) as u64).read_to_end(&mut contents))
        .map_err(|error| format!("Could not read the YAML profile. {error}"))?;
    if contents.len() > LIMIT {
        return Err("The YAML profile exceeds 1 MB.".into());
    }
    decode_yaml(&contents)
}

fn decode_yaml(contents: &[u8]) -> Result<Config, String> {
    let mut config: Config = serde_yaml_ng::from_slice(contents)
        .map_err(|error| format!("Could not read the YAML profile. {error}"))?;
    config.version = VERSION;
    config.validate()?;
    Ok(config)
}

impl Config {
    pub fn validate(&mut self) -> Result<(), String> {
        self.activate = self.activate.trim().to_owned();
        self.direct_search = if self.direct_search.trim().is_empty()
            || self.direct_search.trim().eq_ignore_ascii_case("Off")
        {
            "Off".into()
        } else {
            self.direct_search.trim().to_owned()
        };
        self.refresh = self.refresh.trim().to_ascii_uppercase();
        self.double_click = match self.double_click.trim().to_ascii_uppercase().as_str() {
            "OFF" => "Off".into(),
            other => other.into(),
        };
        self.file_search = match self.file_search.trim().to_ascii_uppercase().as_str() {
            "SPACE" => "Space".into(),
            other => other.into(),
        };
        self.alphabet = self.alphabet.trim().to_ascii_uppercase();
        self.previous_app = normalized_switch_key(&self.previous_app);
        self.next_app = normalized_switch_key(&self.next_app);
        self.last_app = normalized_switch_key(&self.last_app);
        self.go_back = normalized_switch_key(&self.go_back);
        self.go_forward = normalized_switch_key(&self.go_forward);
        let activation = self.hotkey()?;
        if Some(activation) == self.direct_search_hotkey()? {
            return Err("Choose different shortcuts for hint mode and direct search.".into());
        }
        let refresh = self.refresh_key()?;
        let app_bindings = self.app_bindings()?;
        let additional = self.navigation_bindings()?;
        let mut assigned = app_bindings.to_vec();
        for binding in additional.into_iter().flatten() {
            if assigned.contains(&binding) {
                return Err("Choose different shortcuts for app switching and navigation.".into());
            }
            assigned.push(binding);
        }
        if assigned.contains(&activation)
            || self
                .direct_search_hotkey()?
                .is_some_and(|binding| assigned.contains(&binding))
        {
            return Err("Choose different global and navigation shortcuts.".into());
        }
        let slash = unsafe { parse_navigation_key("/", GetKeyboardLayout(0)).ok() };
        if slash.is_some_and(|binding| assigned.contains(&binding)) {
            return Err("The / key is used by the click grid. Choose a different shortcut.".into());
        }
        let app_keys: Vec<_> = assigned
            .iter()
            .filter(|b| b.modifiers.0 == 0)
            .map(|b| b.key)
            .collect();
        if app_bindings[0] == app_bindings[1] || app_keys.contains(&refresh) {
            return Err(
                "Use different keys to refresh, go to the previous app, and go to the next app."
                    .into(),
            );
        }
        if activation.key == refresh {
            return Err("Choose a different key for activation and refresh.".into());
        }
        let search = self.search_key()?;
        if search == refresh || app_keys.contains(&search) {
            return Err("Choose a different key for search.".into());
        }
        let mut used_mode_keys = vec![refresh, search];
        used_mode_keys.extend(&app_keys);
        if self.double_click.is_empty() {
            // Older profiles may already use F2 for another command.
            self.double_click = if used_mode_keys.contains(&u32::from(VK_F2.0)) {
                "Off".into()
            } else {
                "F2".into()
            };
        }
        if self
            .double_click_key()?
            .is_some_and(|key| used_mode_keys.contains(&key))
        {
            return Err("Choose an unused key for double-click.".into());
        }
        let mut seen = [false; 26];
        if self.alphabet.len() < 6
            || !self.alphabet.bytes().all(|letter| {
                letter.is_ascii_uppercase()
                    && !std::mem::replace(&mut seen[(letter - b'A') as usize], true)
            })
        {
            return Err(
                "Hint letters must contain at least 6 distinct letters from A to Z.".into(),
            );
        }
        if self.recent_file_days > 365 {
            return Err("Recent file lookback must be between 0 and 365 days.".into());
        }
        let mut inbox_names = std::collections::HashSet::new();
        self.outlook_inboxes.retain_mut(|name| {
            *name = name.trim().to_owned();
            !name.is_empty() && inbox_names.insert(name.to_lowercase())
        });
        for (digit, shortcut) in self.app_shortcuts.iter().enumerate() {
            if let AppShortcut::Website { url } = shortcut
                && !valid_web_address(url)
            {
                return Err(format!(
                    "Shortcut {digit} needs a valid http:// or https:// address."
                ));
            }
        }
        self.appearance.validate()
    }

    pub fn hotkey(&self) -> Result<Hotkey, String> {
        parse_chord(&self.activate, "Hint mode")
    }

    pub fn direct_search_hotkey(&self) -> Result<Option<Hotkey>, String> {
        if self.direct_search.trim().is_empty()
            || self.direct_search.trim().eq_ignore_ascii_case("Off")
        {
            return Ok(None);
        }
        parse_chord(&self.direct_search, "Direct search").map(Some)
    }

    pub fn refresh_key(&self) -> Result<u32, String> {
        function_key(&self.refresh).ok_or_else(|| "Choose F1–F11 to refresh hints.".into())
    }

    pub fn double_click_key(&self) -> Result<Option<u32>, String> {
        if self.double_click == "Off" {
            return Ok(None);
        }
        function_key(&self.double_click)
            .map(Some)
            .ok_or_else(|| "Choose F1–F11 or Off for double-click.".into())
    }

    pub fn search_key(&self) -> Result<u32, String> {
        if self.file_search == "Space" {
            return Ok(u32::from(VK_SPACE.0));
        }
        function_key(&self.file_search)
            .ok_or_else(|| "Use Space or an unused key from F1–F11 for search.".into())
    }

    pub fn app_bindings(&self) -> Result<[Hotkey; 2], String> {
        unsafe { self.app_bindings_for(GetKeyboardLayout(0)) }
    }

    pub unsafe fn app_bindings_for(&self, layout: HKL) -> Result<[Hotkey; 2], String> {
        Ok([
            parse_navigation_key(&self.previous_app, layout)?,
            parse_navigation_key(&self.next_app, layout)?,
        ])
    }

    pub fn navigation_bindings(&self) -> Result<[Option<Hotkey>; 3], String> {
        unsafe { self.navigation_bindings_for(GetKeyboardLayout(0)) }
    }

    pub unsafe fn navigation_bindings_for(
        &self,
        layout: HKL,
    ) -> Result<[Option<Hotkey>; 3], String> {
        let parse = |value: &str| {
            if value == "Off" || value.is_empty() {
                Ok(None)
            } else {
                parse_navigation_key(value, layout).map(Some)
            }
        };
        Ok([
            parse(&self.last_app)?,
            parse(&self.go_back)?,
            parse(&self.go_forward)?,
        ])
    }
}

fn parse_chord(text: &str, label: &str) -> Result<Hotkey, String> {
    let mut parts: Vec<_> = text.split('+').map(str::trim).collect();
    let key = parts.pop().and_then(virtual_key);
    let mut modifiers = HOT_KEY_MODIFIERS(0);
    for part in parts {
        let modifier = match part.to_ascii_uppercase().as_str() {
            "CTRL" => MOD_CONTROL,
            "ALT" => MOD_ALT,
            "SHIFT" => MOD_SHIFT,
            _ => {
                return Err(format!("{label}: use Ctrl, Alt, or Shift as modifiers."));
            }
        };
        if (modifiers.0 & modifier.0) != 0 {
            return Err(format!("{label}: use each modifier once."));
        }
        modifiers |= modifier;
    }
    match key {
        Some(key) if modifiers.0 & (MOD_CONTROL.0 | MOD_ALT.0) != 0 => {
            Ok(Hotkey { modifiers, key })
        }
        _ => Err(format!(
            "{label} needs Ctrl or Alt and a letter, digit, Space, or F1–F11."
        )),
    }
}

fn normalized_switch_key(text: &str) -> String {
    if let Some(key) = text.trim().to_ascii_uppercase().strip_prefix("SHIFT+") {
        return format!("Shift+{}", normalized_switch_key(key));
    }
    match text.trim().to_ascii_uppercase().as_str() {
        "LEFT" => "Left".to_owned(),
        "RIGHT" => "Right".to_owned(),
        "OFF" | "" => "Off".to_owned(),
        other => other.to_owned(),
    }
}

unsafe fn parse_navigation_key(text: &str, layout: HKL) -> Result<Hotkey, String> {
    let (shift, key) = text
        .strip_prefix("Shift+")
        .map_or((false, text), |key| (true, key));
    if let Some(key) = switch_key(key) {
        return Ok(Hotkey {
            key,
            modifiers: if shift {
                MOD_SHIFT
            } else {
                HOT_KEY_MODIFIERS(0)
            },
        });
    }
    let mut chars = key.chars();
    if let (Some(character), None) = (chars.next(), chars.next()) {
        if matches!(character, ',' | '.' | '-' | '<' | '>' | '?' | '¿' | '/') {
            let code = VkKeyScanExW(character as u16, layout);
            if code >= 0 {
                let flags = (code as u16 >> 8) as u8;
                let mut modifiers = HOT_KEY_MODIFIERS(0);
                for (flag, modifier) in [(1, MOD_SHIFT), (2, MOD_CONTROL), (4, MOD_ALT)] {
                    if flags & flag != 0 {
                        modifiers |= modifier;
                    }
                }
                if shift {
                    modifiers |= MOD_SHIFT;
                }
                return Ok(Hotkey {
                    key: u32::from(code as u8),
                    modifiers,
                });
            }
            // Preserve a saved binding when the current Windows layout lacks this symbol.
            return Ok(Hotkey {
                key: 0x10000 + u32::from(character),
                modifiers: if shift {
                    MOD_SHIFT
                } else {
                    HOT_KEY_MODIFIERS(0)
                },
            });
        }
    }
    Err("Use Left, Right, F1–F11 or a supported symbol such as comma or period.".into())
}

fn switch_key(text: &str) -> Option<u32> {
    match text {
        "Left" => Some(u32::from(VK_LEFT.0)),
        "Right" => Some(u32::from(VK_RIGHT.0)),
        _ => function_key(text),
    }
}

fn virtual_key(text: &str) -> Option<u32> {
    let upper = text.to_ascii_uppercase();
    match upper.as_bytes() {
        [key] if key.is_ascii_alphanumeric() => Some(u32::from(*key)),
        b"SPACE" => Some(u32::from(VK_SPACE.0)),
        _ => function_key(&upper),
    }
}

fn function_key(text: &str) -> Option<u32> {
    let number = text.strip_prefix('F')?.parse::<u32>().ok()?;
    (1..=11)
        .contains(&number)
        .then(|| u32::from(VK_F1.0) + number - 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yaml_round_trips_keyboard_appearance_shortcuts_and_search_settings() {
        let mut config = Config {
            activate: "Ctrl+H".into(),
            double_click: "F8".into(),
            recent_file_days: 21,
            outlook_search: true,
            outlook_inboxes: vec!["Work mailbox".into(), "Projects mailbox".into()],
            appearance: Appearance {
                theme: Theme::Light,
                button_color: "#FFAB40".into(),
                hint_background: "#9ACBFF".into(),
                hint_text: "#111111".into(),
                hint_size: 19,
                dim_percent: 60,
            },
            ..Config::default()
        };
        config.app_shortcuts[0] = AppShortcut::Installed(InstalledApp {
            name: "Example".into(),
            id: "Example.App".into(),
            executable: None,
        });
        config.app_shortcuts[1] = AppShortcut::Path(r"C:\Apps\Sample.exe".into());
        config.app_shortcuts[2] = AppShortcut::Website {
            url: "https://example.com/report?team=one#summary".into(),
        };
        let yaml = serde_yaml_ng::to_string(&config).unwrap();
        assert!(yaml.contains("appearance:"));
        let imported = decode_yaml(yaml.as_bytes()).unwrap();
        assert_eq!(imported.activate, "Ctrl+H");
        assert_eq!(imported.double_click, "F8");
        assert_eq!(imported.recent_file_days, 21);
        assert!(imported.outlook_search);
        assert_eq!(
            imported.outlook_inboxes,
            ["Work mailbox", "Projects mailbox"]
        );
        assert_eq!(imported.appearance.button_rgb(), 0xffab40);
        assert_eq!(imported.appearance.theme, Theme::Light);
        assert_eq!(imported.appearance.hint_rgb(), 0x9acbff);
        assert_eq!(imported.app_shortcuts[0].label(), "Example");
        assert_eq!(imported.app_shortcuts[1].label(), r"C:\Apps\Sample.exe");
        assert!(matches!(
            &imported.app_shortcuts[2],
            AppShortcut::Website { url } if url == "https://example.com/report?team=one#summary"
        ));
        assert_eq!(serde_yaml_ng::to_string(&imported).unwrap(), yaml);
    }

    #[test]
    fn older_settings_default_to_seven_days_and_invalid_profiles_are_rejected() {
        let old: Config = serde_json::from_str(r#"{"activate":"Ctrl+H"}"#).unwrap();
        assert_eq!(old.recent_file_days, 7);
        assert!(!old.outlook_search);
        assert!(old.outlook_inboxes.is_empty());
        assert_eq!(old.appearance.hint_size, 12);
        assert_eq!(old.appearance.theme, Theme::Dark);
        assert_eq!(
            decode_yaml(b"recent_file_days: 0")
                .unwrap()
                .recent_file_days,
            0
        );
        assert!(decode_yaml(b"recent_file_days: 366").is_err());
        assert!(decode_yaml(b"appearance:\n  hint_text: 'mint'").is_err());
        assert!(decode_yaml(b"appearance:\n  hint_size: 23").is_err());
    }

    #[test]
    fn double_click_preserves_existing_bindings_and_rejects_new_conflicts() {
        let default = decode_yaml(b"activate: Ctrl+H").unwrap();
        assert_eq!(default.double_click_key(), Ok(Some(u32::from(VK_F2.0))));
        for yaml in [
            "refresh: F2",
            "file_search: F2",
            "previous_app: F2",
            "next_app: F2",
        ] {
            let mut older: Config =
                serde_yaml_ng::from_str(yaml).expect("an older profile without double-click");
            older.validate().unwrap();
            assert_eq!(older.double_click_key(), Ok(None));
            let explicit = format!("{yaml}\ndouble_click: F2");
            assert!(decode_yaml(explicit.as_bytes()).is_err());
        }
        let off = decode_yaml(b"double_click: off").unwrap();
        assert_eq!(off.double_click_key(), Ok(None));
        assert!(decode_yaml(b"double_click: A").is_err());
        assert!(decode_yaml(b"double_click: F12").is_err());
    }

    #[test]
    fn website_shortcuts_require_a_complete_web_address() {
        assert!(valid_web_address("HTTPS://example.com/a%20b#info"));
        assert!(valid_web_address("http://localhost:3000/dashboard"));
        assert!(valid_web_address("http://[::1]:8080/"));
        for invalid in [
            "https://",
            "https:///dashboard",
            "https://?q=example",
            "https://example.com/a b",
            "https://example.com/\0test",
            "file:///C:/test",
            "mailto:person@example.com",
            "javascript:alert(1)",
        ] {
            assert!(!valid_web_address(invalid), "{invalid:?}");
        }
        assert!(
            decode_yaml(
                b"app_shortcuts: [{url: 'file:///C:/test'}, '', '', '', '', '', '', '', '', '']"
            )
            .is_err()
        );
    }

    #[test]
    fn shifted_app_switching_round_trips_with_other_shortcuts() {
        let config = decode_yaml(b"previous_app: Shift+Left\nnext_app: Shift+Right").unwrap();
        let [previous, next] = config.app_bindings().unwrap();
        assert_eq!(
            previous,
            Hotkey {
                key: u32::from(VK_LEFT.0),
                modifiers: MOD_SHIFT
            }
        );
        assert_eq!(
            next,
            Hotkey {
                key: u32::from(VK_RIGHT.0),
                modifiers: MOD_SHIFT
            }
        );
        let yaml = serde_yaml_ng::to_string(&config).unwrap();
        let restored = decode_yaml(yaml.as_bytes()).unwrap();
        assert_eq!(restored.app_bindings(), config.app_bindings());
        assert!(decode_yaml(b"previous_app: Shift+Right\nnext_app: Shift+Right").is_err());
        assert!(decode_yaml(b"previous_app: Ctrl+Left").is_err());
    }

    #[test]
    fn symbol_bindings_use_active_layout_and_reject_duplicates() {
        let config = decode_yaml(b"previous_app: ','\nnext_app: '.'\nlast_app: '-'").unwrap();
        let [previous, next] = config.app_bindings().unwrap();
        let [last, back, forward] = config.navigation_bindings().unwrap();
        assert_ne!(previous, next);
        assert!(last.is_some());
        assert!(back.is_none() && forward.is_none());
        assert!(decode_yaml(b"previous_app: ','\nnext_app: ','").is_err());
        assert!(decode_yaml(b"go_back: '/'").is_err());
    }

    fn temporary(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("indexer-{name}-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        folder.join("bindings.json")
    }

    #[test]
    fn unusable_settings_are_copied_aside_and_reported() {
        for (name, contents) in [
            ("syntax", "{ not json"),
            ("invalid", r#"{"version":1,"recent_file_days":9999}"#),
        ] {
            let path = temporary(name);
            fs::write(&path, contents).unwrap();
            let error = load_from(&path).unwrap_err();
            assert!(error.contains("bindings.invalid.json"), "{error}");
            let backup = path.with_extension("invalid.json");
            assert_eq!(fs::read_to_string(backup).unwrap(), contents);
            assert_eq!(fs::read_to_string(&path).unwrap(), contents);
            fs::remove_dir_all(path.parent().unwrap()).unwrap();
        }
    }

    #[test]
    fn a_missing_settings_file_loads_defaults() {
        let path = temporary("missing");
        assert_eq!(load_from(&path).unwrap().version, VERSION);
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn old_defaults_migrate_once_and_later_choices_are_kept() {
        let old = r#"{"appearance":{"hint_size":14},"previous_app":"Left","next_app":"Right"}"#;
        let migrated = decode_settings(old).unwrap();
        assert_eq!(migrated.version, VERSION);
        assert_eq!(migrated.appearance.hint_size, 12);
        assert_eq!(migrated.previous_app, "Shift+Left");
        assert_eq!(migrated.next_app, "Shift+Right");

        let mut chosen = migrated;
        chosen.appearance.hint_size = 14;
        chosen.previous_app = "Left".into();
        chosen.next_app = "Right".into();
        let saved = serde_json::to_string(&chosen).unwrap();
        let reloaded = decode_settings(&saved).unwrap();
        assert_eq!(reloaded.appearance.hint_size, 14);
        assert_eq!(reloaded.previous_app, "Left");
        assert_eq!(reloaded.next_app, "Right");
    }

    #[test]
    fn network_program_shortcuts_are_counted() {
        let shortcuts = [
            AppShortcut::Path(r"\\server\share\tool.exe".into()),
            AppShortcut::Path("//server/share/tool.lnk".into()),
            AppShortcut::Path(r"C:\Apps\tool.exe".into()),
            AppShortcut::Website {
                url: "https://example.com".into(),
            },
        ];
        assert_eq!(network_shortcuts(&shortcuts), 2);
    }
}
