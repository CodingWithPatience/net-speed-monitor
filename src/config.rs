//! Versioned JSON settings stored under `%LOCALAPPDATA%\NetSpeedMonitor`.

use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

pub const CONFIG_VERSION: u32 = 1;
pub const CONFIG_FILE_NAME: &str = "config.json";
pub const APP_DIR_NAME: &str = "NetSpeedMonitor";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub version: u32,
    pub interface: InterfaceSelection,
    pub bar: BarConfig,
    pub startup: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: CONFIG_VERSION,
            interface: InterfaceSelection::Auto,
            bar: BarConfig::default(),
            startup: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum InterfaceSelection {
    #[default]
    Auto,
    Manual {
        guid: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BarConfig {
    pub auto_hide: bool,
    pub placement: Option<Placement>,
}

impl Default for BarConfig {
    fn default() -> Self {
        Self {
            auto_hide: true,
            placement: None,
        }
    }
}

/// Direction of the dock. Only `Left` and `Right` can be folded out of a screen edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Dock {
    #[default]
    None,
    Left,
    Right,
    Top,
    Bottom,
}

impl Dock {
    pub fn is_side(self) -> bool {
        matches!(self, Self::Left | Self::Right)
    }
}

/// Logical, work-area-relative position of the expanded compact bar.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Placement {
    pub monitor: String,
    pub dock: Dock,
    pub x_dp: i32,
    pub y_dp: i32,
}

pub fn config_path() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA").or_else(|| std::env::var_os("APPDATA"))?;
    Some(
        PathBuf::from(base)
            .join(APP_DIR_NAME)
            .join(CONFIG_FILE_NAME),
    )
}

/// Load settings. A missing file yields defaults. An unreadable/corrupt file is
/// moved aside and defaults are returned so the app can always start.
pub fn load(path: &Path) -> Config {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Config::default(),
        Err(_) => return Config::default(),
    };

    match serde_json::from_slice::<Config>(&bytes) {
        Ok(mut config) => {
            config.version = CONFIG_VERSION;
            config
        }
        Err(_) => {
            let mut backup = path.as_os_str().to_os_string();
            backup.push(".invalid");
            let backup = PathBuf::from(backup);
            if fs::rename(path, &backup).is_err() {
                let _ = fs::remove_file(path);
            }
            Config::default()
        }
    }
}

/// Save with a same-directory temporary file followed by a rename. This keeps
/// the previous configuration intact if serialization or writing fails.
pub fn save(path: &Path, config: &Config) -> Result<(), String> {
    let dir = path
        .parent()
        .ok_or_else(|| "configuration path has no parent directory".to_string())?;
    fs::create_dir_all(dir).map_err(|e| format!("create config directory: {e}"))?;
    let text =
        serde_json::to_string_pretty(config).map_err(|e| format!("serialize config: {e}"))?;
    let tmp = path.with_extension("json.tmp");
    {
        let mut file =
            fs::File::create(&tmp).map_err(|e| format!("create temporary config: {e}"))?;
        file.write_all(text.as_bytes())
            .and_then(|()| file.write_all(b"\n"))
            .and_then(|()| file.sync_all())
            .map_err(|e| format!("write temporary config: {e}"))?;
    }
    fs::rename(&tmp, path).map_err(|e| format!("replace config file: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_path(name: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir()
            .join(format!(
                "net-speed-monitor-tests-{}-{nonce}",
                std::process::id()
            ))
            .join(name)
    }

    #[test]
    fn defaults_are_small_and_predictable() {
        let config = Config::default();
        assert_eq!(config.version, CONFIG_VERSION);
        assert_eq!(config.interface, InterfaceSelection::Auto);
        assert!(config.bar.auto_hide);
        assert!(config.bar.placement.is_none());
        assert!(!config.startup);
    }

    #[test]
    fn round_trips_all_fields() {
        let path = temp_path("config.json");
        let config = Config {
            version: CONFIG_VERSION,
            interface: InterfaceSelection::Manual {
                guid: "00112233-4455-6677-8899-aabbccddeeff".into(),
            },
            bar: BarConfig {
                auto_hide: false,
                placement: Some(Placement {
                    monitor: r"\\.\DISPLAY2".into(),
                    dock: Dock::Right,
                    x_dp: 0,
                    y_dp: 420,
                }),
            },
            startup: true,
        };
        save(&path, &config).unwrap();
        assert_eq!(load(&path), config);
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn missing_fields_fall_back_to_defaults() {
        let path = temp_path("partial.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, r#"{"bar":{"auto_hide":false},"unknown":42}"#).unwrap();
        let config = load(&path);
        assert!(!config.bar.auto_hide);
        assert!(config.bar.placement.is_none());
        assert_eq!(config.interface, InterfaceSelection::Auto);
        assert!(!config.startup);
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn corrupt_file_is_set_aside_and_defaults_are_used() {
        let path = temp_path("broken.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"{ not json").unwrap();
        assert_eq!(load(&path), Config::default());
        assert!(!path.exists());
        let backup = PathBuf::from(format!("{}.invalid", path.display()));
        assert!(backup.exists());
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }
}
