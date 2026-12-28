use std::{fmt, fs, io, path::PathBuf};

pub const SHIFT: u64 = 1 << 17;
pub const CONTROL: u64 = 1 << 18;
pub const OPTION: u64 = 1 << 19;
pub const COMMAND: u64 = 1 << 20;
pub const MODIFIERS: u64 = SHIFT | CONTROL | OPTION | COMMAND;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Space,
    Tab,
    Return,
    Function(u8),
    Letter(char),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shortcut {
    pub modifiers: u64,
    pub key: Key,
}

impl Shortcut {
    fn parse(value: &str, global: bool) -> Result<Self, String> {
        let mut parts = value.split('+').map(str::trim).peekable();
        let mut modifiers = 0;
        while let Some(part) = parts.next() {
            if parts.peek().is_none() {
                let key = match part.to_ascii_uppercase().as_str() {
                    "SPACE" => Key::Space,
                    "TAB" => Key::Tab,
                    "RETURN" | "ENTER" => Key::Return,
                    letter if letter.len() == 1 && letter.as_bytes()[0].is_ascii_uppercase() => {
                        Key::Letter(char::from(letter.as_bytes()[0]))
                    }
                    function => function
                        .strip_prefix('F')
                        .and_then(|n| n.parse::<u8>().ok())
                        .filter(|n| (1..=12).contains(n))
                        .map(Key::Function)
                        .ok_or("Choose a letter, Space, Tab, Return, or F1–F12.")?,
                };
                if (global || !matches!(key, Key::Function(_)))
                    && modifiers & (CONTROL | OPTION | COMMAND) == 0
                {
                    return Err(
                        "Include Control, Option, or Command. Refresh can also use F1–F12 alone."
                            .into(),
                    );
                }
                return Ok(Self { modifiers, key });
            }
            let flag = match part.to_ascii_lowercase().as_str() {
                "shift" => SHIFT,
                "ctrl" | "control" => CONTROL,
                "alt" | "option" => OPTION,
                "cmd" | "command" => COMMAND,
                _ => return Err(format!("Unknown modifier '{part}'.")),
            };
            if modifiers & flag != 0 {
                return Err(format!("Repeated modifier '{part}'."));
            }
            modifiers |= flag;
        }
        Err("Enter a shortcut.".into())
    }
}

impl fmt::Display for Shortcut {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (flag, label) in [
            (CONTROL, "Control"),
            (OPTION, "Option"),
            (SHIFT, "Shift"),
            (COMMAND, "Command"),
        ] {
            if self.modifiers & flag != 0 {
                write!(out, "{label}+")?;
            }
        }
        match self.key {
            Key::Space => out.write_str("Space"),
            Key::Tab => out.write_str("Tab"),
            Key::Return => out.write_str("Return"),
            Key::Function(n) => write!(out, "F{n}"),
            Key::Letter(c) => write!(out, "{c}"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

impl Theme {
    pub const ALL: [Self; 3] = [Self::System, Self::Light, Self::Dark];

    pub fn name(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }
}

/// Number keys that open an assigned app or website while hints show: 1–9 then 0.
pub const APP_SLOTS: usize = 10;

pub fn slot_key(slot: usize) -> usize {
    (slot + 1) % APP_SLOTS
}

/// Hint letters that put each layout's home row first.
pub const LAYOUTS: [(&str, &str); 3] = [
    ("QWERTY", "ASDFGHJKLQWERTYUIOPZXCVBNM"),
    ("AZERTY", "QSDFGHJKLMAZERTYUIOPWXCVBN"),
    ("QWERTZ", "ASDFGHJKLQWERTZUIOPYXCVBNM"),
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub activation: Shortcut,
    pub launcher: Shortcut,
    pub refresh: Shortcut,
    pub alphabet: String,
    pub theme: Theme,
    /// Colors as `#RRGGBB`.
    pub hint_background: String,
    pub hint_text: String,
    pub hint_size: u8,
    pub dim_percent: u8,
    /// Days of recently used files the empty launcher lists; 0 hides them.
    pub recent_days: u16,
    /// The mail app chosen for results, or empty for the web.
    pub mail_app: String,
    /// Whether a connected Gmail account is indexed.
    pub gmail: bool,
    /// Whether a connected Microsoft account is indexed.
    pub microsoft: bool,
    /// Whether connected Slack and Teams accounts are indexed.
    pub slack: bool,
    pub teams: bool,
    /// The cloud folders whose file names are indexed.
    pub cloud_folders: Vec<String>,
    /// An application path or web address per number key, or empty.
    pub apps: [String; APP_SLOTS],
}

impl Default for Config {
    fn default() -> Self {
        Self {
            activation: Shortcut {
                modifiers: CONTROL | SHIFT,
                key: Key::Space,
            },
            launcher: Shortcut {
                modifiers: OPTION,
                key: Key::Space,
            },
            refresh: Shortcut {
                modifiers: 0,
                key: Key::Function(5),
            },
            alphabet: LAYOUTS[0].1.into(),
            theme: Theme::System,
            hint_background: "#A3F2C2".into(),
            hint_text: "#000000".into(),
            hint_size: 12,
            dim_percent: 0,
            recent_days: 7,
            mail_app: String::new(),
            gmail: true,
            microsoft: true,
            slack: false,
            teams: false,
            cloud_folders: Vec::new(),
            apps: Default::default(),
        }
    }
}

impl Config {
    pub fn from_fields(
        activation: &str,
        launcher: &str,
        refresh: &str,
        alphabet: &str,
    ) -> Result<Self, String> {
        let activation = Shortcut::parse(activation, true)
            .map_err(|error| format!("Activate hints. {error}"))?;
        let launcher = Shortcut::parse(launcher, true)
            .map_err(|error| format!("Open the launcher. {error}"))?;
        let refresh =
            Shortcut::parse(refresh, false).map_err(|error| format!("Refresh hints. {error}"))?;
        if activation == refresh || activation == launcher || launcher == refresh {
            return Err("Choose a different shortcut for each action.".into());
        }
        let alphabet = alphabet.trim().to_ascii_uppercase();
        let mut seen = [false; 26];
        if alphabet.len() < 6
            || !alphabet.bytes().all(|key| {
                key.is_ascii_uppercase()
                    && !std::mem::replace(&mut seen[(key - b'A') as usize], true)
            })
        {
            return Err("Hint letters need at least six different A–Z letters.".into());
        }
        Ok(Self {
            activation,
            launcher,
            refresh,
            alphabet,
            ..Self::default()
        })
    }

    /// Sets one of the settings that is not a shortcut or the hint alphabet.
    pub fn set(&mut self, field: &str, value: &str) -> Result<(), String> {
        let value = value.trim();
        let number = |low: u16, high: u16, label: &str| {
            value
                .parse::<u16>()
                .ok()
                .filter(|number| (low..=high).contains(number))
                .ok_or_else(|| format!("{label} must be between {low} and {high}."))
        };
        let color = |label: &str| {
            parse_color(value)
                .map(|_| value.to_ascii_uppercase())
                .ok_or_else(|| format!("{label} must be a color such as #00D2FF."))
        };
        match field {
            "theme" => {
                self.theme = Theme::ALL
                    .into_iter()
                    .find(|theme| theme.name() == value)
                    .ok_or("Theme must be system, light or dark.")?;
            }
            "hint_background" => self.hint_background = color("Hint background")?,
            "hint_text" => self.hint_text = color("Hint text color")?,
            "hint_size" => self.hint_size = number(12, 22, "Hint size")? as u8,
            "dim_percent" => self.dim_percent = number(0, 90, "Overlay dimming")? as u8,
            "mail_app" => {
                if !value.is_empty()
                    && (!value.starts_with('/') || value.chars().any(char::is_control))
                {
                    return Err("The mail app must be a full path.".into());
                }
                value.clone_into(&mut self.mail_app);
            }
            "gmail" => {
                self.gmail = match value {
                    "on" => true,
                    "off" => false,
                    _ => return Err("Gmail must be on or off.".into()),
                };
            }
            "microsoft" => {
                self.microsoft = match value {
                    "on" => true,
                    "off" => false,
                    _ => return Err("Microsoft mail must be on or off.".into()),
                };
            }
            "slack" | "teams" => {
                let on = match value {
                    "on" => true,
                    "off" => false,
                    _ => return Err("Messaging must be on or off.".into()),
                };
                if field == "slack" {
                    self.slack = on;
                } else {
                    self.teams = on;
                }
            }
            // One line per folder.
            "cloud" => {
                if !value.starts_with('/') || value.chars().any(char::is_control) {
                    return Err("A cloud folder must be a full path.".into());
                }
                self.cloud_folders.push(value.to_owned());
            }
            "recent_days" => self.recent_days = number(0, 365, "Recent file lookback")?,
            _ => {
                let slot = field
                    .strip_prefix("app_")
                    .and_then(|key| key.parse::<usize>().ok())
                    .filter(|&key| key < APP_SLOTS)
                    .map(|key| (key + APP_SLOTS - 1) % APP_SLOTS)
                    .ok_or_else(|| format!("Unknown settings field '{field}'."))?;
                if !value.is_empty() && !valid_app(value) {
                    return Err(format!(
                        "App shortcut {} must be a full path or a web address.",
                        slot_key(slot)
                    ));
                }
                self.apps[slot] = value.to_owned();
            }
        }
        Ok(())
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        let defaults = Self::default();
        let default_activation = defaults.activation.to_string();
        let default_launcher = defaults.launcher.to_string();
        let default_refresh = defaults.refresh.to_string();
        let mut activation = default_activation.as_str();
        let mut launcher = default_launcher.as_str();
        let mut refresh = default_refresh.as_str();
        let mut alphabet = defaults.alphabet.as_str();
        let mut others = Vec::new();
        for line in text.lines().map(str::trim) {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (field, value) = line
                .split_once('=')
                .ok_or("Expected a setting followed by '='.")?;
            match field.trim() {
                "activate" => activation = value.trim(),
                "launcher" => launcher = value.trim(),
                "refresh" => refresh = value.trim(),
                "hint_letters" => alphabet = value.trim(),
                field => others.push((field, value)),
            }
        }
        let mut config = Self::from_fields(activation, launcher, refresh, alphabet)?;
        for (field, value) in others {
            config.set(field, value)?;
        }
        Ok(config)
    }

    pub fn serialize(&self) -> String {
        let mut text = format!(
            "activate={}\nlauncher={}\nrefresh={}\nhint_letters={}\ntheme={}\n\
             hint_background={}\nhint_text={}\nhint_size={}\ndim_percent={}\nrecent_days={}\n",
            self.activation,
            self.launcher,
            self.refresh,
            self.alphabet,
            self.theme.name(),
            self.hint_background,
            self.hint_text,
            self.hint_size,
            self.dim_percent,
            self.recent_days,
        );
        text.push_str(if self.gmail {
            "gmail=on\n"
        } else {
            "gmail=off\n"
        });
        text.push_str(if self.microsoft {
            "microsoft=on\n"
        } else {
            "microsoft=off\n"
        });
        for (name, on) in [("slack", self.slack), ("teams", self.teams)] {
            let value = if on { "on" } else { "off" };
            text.push_str(&format!("{name}={value}\n"));
        }
        if !self.mail_app.is_empty() {
            text.push_str(&format!("mail_app={}\n", self.mail_app));
        }
        for folder in &self.cloud_folders {
            text.push_str(&format!("cloud={folder}\n"));
        }
        for (slot, app) in self.apps.iter().enumerate() {
            if !app.is_empty() {
                text.push_str(&format!("app_{}={app}\n", slot_key(slot)));
            }
        }
        text
    }
}

pub fn parse_color(value: &str) -> Option<[u8; 3]> {
    let digits = value.strip_prefix('#')?;
    if digits.len() != 6 || !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let number = u32::from_str_radix(digits, 16).ok()?;
    let [_, red, green, blue] = number.to_be_bytes();
    Some([red, green, blue])
}

pub fn is_web_address(value: &str) -> bool {
    ["https://", "http://"].iter().any(|scheme| {
        value
            .strip_prefix(scheme)
            .is_some_and(|rest| !rest.is_empty() && !rest.starts_with('/'))
    }) && !value.chars().any(|c| c.is_whitespace() || c.is_control())
}

fn valid_app(value: &str) -> bool {
    is_web_address(value) || (value.starts_with('/') && !value.chars().any(char::is_control))
}

/// Where settings and indexes live.
pub fn data_directory() -> Result<PathBuf, String> {
    let home = std::env::var_os("HOME").ok_or("macOS did not provide a home folder.")?;
    Ok(PathBuf::from(home).join("Library/Application Support/Indexer"))
}

fn settings_path() -> Result<PathBuf, String> {
    Ok(data_directory()?.join("keyboard.conf"))
}

pub fn load() -> Result<Config, String> {
    match fs::read_to_string(settings_path()?) {
        Ok(text) => Config::parse(&text),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Config::default()),
        Err(error) => Err(format!("Could not read the shortcut settings. {error}")),
    }
}

pub fn save(config: &Config) -> Result<(), String> {
    write(config, &settings_path()?)
}

pub fn write(config: &Config, path: &std::path::Path) -> Result<(), String> {
    let staging = path.with_extension(format!("{}.tmp", std::process::id()));
    let write = || {
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(&staging, config.serialize())?;
        fs::rename(&staging, path)
    };
    write().map_err(|error| format!("Could not save the shortcut settings. {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn customizable_chords_and_alphabet_round_trip() {
        let config =
            Config::from_fields("cmd+alt+H", "cmd+Space", "Ctrl+Shift+F8", "asdfghjkl").unwrap();
        assert_eq!(
            config.activation,
            Shortcut {
                modifiers: COMMAND | OPTION,
                key: Key::Letter('H')
            }
        );
        assert_eq!(config.alphabet, "ASDFGHJKL");
        assert_eq!(Config::parse(&config.serialize()).unwrap(), config);
        assert_eq!(
            Config::parse("# Use default keys\nhint_letters=ZXCVBN\n")
                .unwrap()
                .refresh,
            Config::default().refresh
        );
    }

    #[test]
    fn rejects_bindings_that_could_capture_normal_typing_or_conflict() {
        for (activate, refresh, letters) in [
            ("H", "F5", "ASDFGH"),
            ("Shift+Tab", "F5", "ASDFGH"),
            ("Ctrl+H", "Ctrl+H", "ASDFGH"),
            ("Ctrl+Ctrl+H", "F5", "ASDFGH"),
            ("Ctrl+H", "A", "ASDFGH"),
            ("Ctrl+H", "F13", "ASDFGH"),
            ("Ctrl+H", "F5", "ASDFGHHA"),
            ("Ctrl+H", "F5", "ASDFG"),
        ] {
            assert!(Config::from_fields(activate, "Alt+Space", refresh, letters).is_err());
        }
        assert!(Config::from_fields("Ctrl+H", "Ctrl+H", "F5", "ASDFGH").is_err());
    }

    #[test]
    fn every_setting_survives_saving_and_bad_values_are_refused() {
        let mut config = Config::default();
        for (field, value) in [
            ("theme", "dark"),
            ("hint_background", "#00d2ff"),
            ("hint_size", "18"),
            ("dim_percent", "40"),
            ("recent_days", "0"),
            ("app_1", "/Applications/Safari.app"),
            ("gmail", "off"),
            ("microsoft", "off"),
            ("slack", "on"),
            ("teams", "on"),
            ("mail_app", "/System/Applications/Mail.app"),
            ("cloud", "/Users/me/Library/CloudStorage/GoogleDrive-a@b.io"),
            ("app_0", "https://example.com/a?b=c"),
        ] {
            config.set(field, value).unwrap();
        }
        assert_eq!(config.apps[0], "/Applications/Safari.app");
        assert_eq!(config.apps[9], "https://example.com/a?b=c");
        assert_eq!(Config::parse(&config.serialize()).unwrap(), config);
        for (field, value) in [
            ("hint_size", "40"),
            ("hint_text", "blue"),
            ("app_2", "relative/path"),
            ("app_2", "file:///etc/passwd"),
            ("app_11", ""),
            ("unknown", "1"),
        ] {
            assert!(config.set(field, value).is_err(), "{field}={value}");
        }
    }
}
