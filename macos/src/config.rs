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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub activation: Shortcut,
    pub launcher: Shortcut,
    pub refresh: Shortcut,
    pub alphabet: String,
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
            alphabet: "ASDFGHJKLQWERTYUIOPZXCVBNM".into(),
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
        })
    }

    fn parse(text: &str) -> Result<Self, String> {
        let defaults = Self::default();
        let default_activation = defaults.activation.to_string();
        let default_launcher = defaults.launcher.to_string();
        let default_refresh = defaults.refresh.to_string();
        let mut activation = default_activation.as_str();
        let mut launcher = default_launcher.as_str();
        let mut refresh = default_refresh.as_str();
        let mut alphabet = defaults.alphabet.as_str();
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
                _ => return Err(format!("Unknown settings field '{}'.", field.trim())),
            }
        }
        Self::from_fields(activation, launcher, refresh, alphabet)
    }

    fn serialize(&self) -> String {
        format!(
            "activate={}\nlauncher={}\nrefresh={}\nhint_letters={}\n",
            self.activation, self.launcher, self.refresh, self.alphabet
        )
    }
}

fn settings_path() -> Result<PathBuf, String> {
    let home = std::env::var_os("HOME").ok_or("macOS did not provide a home folder.")?;
    Ok(PathBuf::from(home).join("Library/Application Support/Indexer/keyboard.conf"))
}

pub fn load() -> Result<Config, String> {
    match fs::read_to_string(settings_path()?) {
        Ok(text) => Config::parse(&text),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Config::default()),
        Err(error) => Err(format!("Could not read the shortcut settings. {error}")),
    }
}

pub fn save(config: &Config) -> Result<(), String> {
    let path = settings_path()?;
    let staging = path.with_extension(format!("{}.tmp", std::process::id()));
    let write = || {
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(&staging, config.serialize())?;
        fs::rename(&staging, &path)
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
}
