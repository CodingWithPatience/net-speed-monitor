//! Local calendar-day traffic totals (today only; no history database).
//! Stored in `traffic.json` next to the settings file.

use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::Path;

pub const TRAFFIC_FILE_NAME: &str = "traffic.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DailyTraffic {
    /// Local calendar day encoded as `YYYYMMDD`.
    pub day: u32,
    pub up_bytes: u64,
    pub down_bytes: u64,
}

impl Default for DailyTraffic {
    fn default() -> Self {
        Self::for_day(0)
    }
}

impl DailyTraffic {
    pub fn for_day(day: u32) -> Self {
        Self {
            day,
            up_bytes: 0,
            down_bytes: 0,
        }
    }

    /// Add measured bytes. Returns true when a new day replaced the old totals.
    pub fn add(&mut self, day: u32, up_bytes: u64, down_bytes: u64) -> bool {
        let mut rolled = false;
        if self.day != day {
            *self = Self::for_day(day);
            rolled = true;
        }
        self.up_bytes = self.up_bytes.saturating_add(up_bytes);
        self.down_bytes = self.down_bytes.saturating_add(down_bytes);
        rolled
    }

    /// Check for midnight rollover while sampling is paused.
    pub fn roll_to_day(&mut self, day: u32) -> bool {
        if self.day == day {
            return false;
        }
        *self = Self::for_day(day);
        true
    }
}

/// Load today's totals. Missing, invalid, or stale (another day's) files yield
/// zero totals for `today`; a corrupt file is moved aside like config.json.
pub fn load(path: &Path, today: u32) -> DailyTraffic {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return DailyTraffic::for_day(today);
        }
        Err(_) => return DailyTraffic::for_day(today),
    };
    match serde_json::from_slice::<DailyTraffic>(&bytes) {
        Ok(traffic) if traffic.day == today => traffic,
        Ok(_) => DailyTraffic::for_day(today),
        Err(_) => {
            let mut backup = path.as_os_str().to_os_string();
            backup.push(".invalid");
            if fs::rename(path, &backup).is_err() {
                let _ = fs::remove_file(path);
            }
            DailyTraffic::for_day(today)
        }
    }
}

pub fn save(path: &Path, traffic: &DailyTraffic) -> Result<(), String> {
    let dir = path
        .parent()
        .ok_or_else(|| "traffic path has no parent directory".to_string())?;
    fs::create_dir_all(dir).map_err(|e| format!("create traffic directory: {e}"))?;
    let text =
        serde_json::to_string_pretty(traffic).map_err(|e| format!("serialize traffic: {e}"))?;
    let tmp = path.with_extension("json.tmp");
    {
        let mut file =
            fs::File::create(&tmp).map_err(|e| format!("create temporary traffic file: {e}"))?;
        file.write_all(text.as_bytes())
            .and_then(|()| file.write_all(b"\n"))
            .and_then(|()| file.sync_all())
            .map_err(|e| format!("write temporary traffic file: {e}"))?;
    }
    fs::rename(&tmp, path).map_err(|e| format!("replace traffic file: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_path(name: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir()
            .join(format!(
                "net-speed-monitor-traffic-tests-{}-{nonce}",
                std::process::id()
            ))
            .join(name)
    }

    #[test]
    fn adds_within_a_day_and_resets_on_rollover() {
        let mut traffic = DailyTraffic::for_day(20261218);
        assert!(!traffic.add(20261218, 100, 500));
        assert!(!traffic.add(20261218, 50, 250));
        assert_eq!((traffic.up_bytes, traffic.down_bytes), (150, 750));
        assert!(traffic.add(20261219, 10, 20));
        assert_eq!(traffic.day, 20261219);
        assert_eq!((traffic.up_bytes, traffic.down_bytes), (10, 20));
        assert!(traffic.roll_to_day(20261220));
        assert_eq!(traffic, DailyTraffic::for_day(20261220));
    }

    #[test]
    fn round_trips_today_and_discards_another_day() {
        let path = temp_path("traffic.json");
        let traffic = DailyTraffic {
            day: 20261218,
            up_bytes: 1234,
            down_bytes: 5678,
        };
        save(&path, &traffic).unwrap();
        assert_eq!(load(&path, 20261218), traffic);
        assert_eq!(load(&path, 20261219), DailyTraffic::for_day(20261219));
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn corrupt_traffic_file_is_set_aside_and_zeroed() {
        let path = temp_path("traffic.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"not-json").unwrap();
        assert_eq!(load(&path, 20261218), DailyTraffic::for_day(20261218));
        assert!(!path.exists());
        assert!(PathBuf::from(format!("{}.invalid", path.display())).exists());
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }
}
