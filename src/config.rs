use std::fs;
use std::path::PathBuf;

pub const MIN_POLL_INTERVAL_SECS: u64 = 30;
pub const MAX_POLL_INTERVAL_SECS: u64 = 120;
pub const POLL_INTERVAL_OPTIONS: [u64; 4] = [30, 45, 60, 120];

/// Validated polling interval guaranteed to remain within `[30, 120]` seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PollInterval(u64);

impl PollInterval {
    pub const DEFAULT: Self = Self(45);

    #[inline]
    pub const fn clamped(secs: u64) -> Self {
        if secs < MIN_POLL_INTERVAL_SECS {
            Self(MIN_POLL_INTERVAL_SECS)
        } else if secs > MAX_POLL_INTERVAL_SECS {
            Self(MAX_POLL_INTERVAL_SECS)
        } else {
            Self(secs)
        }
    }

    #[inline]
    pub const fn as_secs(self) -> u64 {
        self.0
    }
}

impl Default for PollInterval {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl TryFrom<u64> for PollInterval {
    type Error = u64;

    #[inline]
    fn try_from(value: u64) -> Result<Self, Self::Error> {
        if (MIN_POLL_INTERVAL_SECS..=MAX_POLL_INTERVAL_SECS).contains(&value) {
            Ok(Self(value))
        } else {
            Err(value)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppConfig {
    pub show_taskbar_overlay: bool,
    pub poll_interval: PollInterval,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            show_taskbar_overlay: true,
            poll_interval: PollInterval::DEFAULT,
        }
    }
}

pub fn load() -> AppConfig {
    let Some(path) = config_path() else {
        return AppConfig::default();
    };
    let Ok(content) = fs::read_to_string(path) else {
        return AppConfig::default();
    };
    parse_config(&content)
}

pub fn save(cfg: &AppConfig) {
    let Some(path) = config_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let tmp_path = path.with_extension("ini.tmp");
    let data = serialize_config(cfg);
    if fs::write(&tmp_path, &data).is_ok() {
        if fs::rename(&tmp_path, &path).is_err() {
            let _ = fs::write(&path, &data);
            let _ = fs::remove_file(&tmp_path);
        }
    } else {
        let _ = fs::remove_file(&tmp_path);
        let _ = fs::write(&path, &data);
    }
}

pub fn parse_config(text: &str) -> AppConfig {
    let mut cfg = AppConfig::default();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((key, val)) = line.split_once('=') {
            let key = key.trim();
            let val = val.trim();
            match key {
                "show_taskbar_overlay" => {
                    if let Ok(b) = val.parse::<bool>() {
                        cfg.show_taskbar_overlay = b;
                    }
                }
                "poll_interval_secs" => {
                    if let Ok(secs) = val.parse::<u64>() {
                        cfg.poll_interval = PollInterval::clamped(secs);
                    }
                }
                _ => {}
            }
        }
    }
    cfg
}

pub fn serialize_config(cfg: &AppConfig) -> String {
    format!(
        "show_taskbar_overlay={}\npoll_interval_secs={}\n",
        cfg.show_taskbar_overlay,
        cfg.poll_interval.as_secs()
    )
}

fn config_path() -> Option<PathBuf> {
    if let Some(appdata) = std::env::var_os("APPDATA") {
        let mut p = PathBuf::from(appdata);
        p.push("battery-monitor");
        p.push("config.ini");
        return Some(p);
    }
    let mut p = std::env::current_exe().ok()?;
    p.pop();
    p.push("config.ini");
    Some(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_config() {
        let cfg = AppConfig {
            show_taskbar_overlay: false,
            poll_interval: PollInterval::clamped(60),
        };
        let serialized = serialize_config(&cfg);
        assert_eq!(parse_config(&serialized), cfg);
    }

    #[test]
    fn clamps_invalid_interval_and_ignores_unknown_keys() {
        let parsed = parse_config(
            "# comment\nunknown=123\nshow_taskbar_overlay=true\npoll_interval_secs=5\n",
        );
        assert!(parsed.show_taskbar_overlay);
        assert_eq!(parsed.poll_interval.as_secs(), MIN_POLL_INTERVAL_SECS);

        let high = parse_config("poll_interval_secs=999\n");
        assert_eq!(high.poll_interval.as_secs(), MAX_POLL_INTERVAL_SECS);
    }

    proptest::proptest! {
        #[test]
        fn parse_config_arbitrary_text_never_panics_and_clamps_interval(text in "\\PC{0,256}") {
            let cfg = parse_config(&text);
            let secs = cfg.poll_interval.as_secs();
            proptest::prop_assert!((MIN_POLL_INTERVAL_SECS..=MAX_POLL_INTERVAL_SECS).contains(&secs));
        }

        #[test]
        fn config_roundtrip_arbitrary_values(
            show in proptest::prelude::any::<bool>(),
            secs in 0u64..=500u64,
        ) {
            let cfg = AppConfig {
                show_taskbar_overlay: show,
                poll_interval: PollInterval::clamped(secs),
            };
            let s = serialize_config(&cfg);
            proptest::prop_assert_eq!(parse_config(&s), cfg);
        }
    }
}
