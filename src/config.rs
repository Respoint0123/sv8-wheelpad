use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub device: Device,
    pub filter: FilterConfig,
    pub zones: Zones,
    pub scroll: Scroll,
    pub dial: Dial,
    pub ipc: Ipc,
    pub log: Log,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Device {
    pub path: Option<PathBuf>,
    pub name: String,
    pub keyboard_name: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct FilterConfig {
    pub palm_pressure: i32,
    pub palm_major: i32,
    pub boundary_guard: bool,
    pub disable_pinch: bool,
    pub max_fingers: u8,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Zones {
    pub outer_ring_min_mm: f64,
    pub resolution_per_mm: f64,
    pub start_arc_enable: bool,
    pub start_arc_min_deg: f64,
    pub start_arc_max_deg: f64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Scroll {
    pub enable: bool,
    pub reverse_vertical: bool,
    pub horizontal_enable: bool,
    pub reverse_horizontal: bool,
    pub sensitivity: i32,
    pub horizontal_start: i32,
    pub horizontal_end: i32,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Dial {
    pub enable: bool,
    pub modifiers: Vec<String>,
    pub detent_deg: f64,
    pub emit_wheel: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Ipc {
    pub enable: bool,
    pub socket_path: Option<PathBuf>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Log {
    pub level: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            device: Device::default(),
            filter: FilterConfig::default(),
            zones: Zones::default(),
            scroll: Scroll::default(),
            dial: Dial::default(),
            ipc: Ipc::default(),
            log: Log::default(),
        }
    }
}

impl Default for Device {
    fn default() -> Self {
        Self {
            path: None,
            name: "Synaptics TM3136-020".to_string(),
            keyboard_name: Some("AT Translated Set 2 keyboard".to_string()),
        }
    }
}

impl Default for FilterConfig {
    fn default() -> Self {
        Self {
            palm_pressure: 120,
            palm_major: 12,
            boundary_guard: true,
            disable_pinch: true,
            max_fingers: 2,
        }
    }
}

impl Default for Zones {
    fn default() -> Self {
        Self {
            outer_ring_min_mm: 10.0,
            resolution_per_mm: 20.0,
            start_arc_enable: false,
            start_arc_min_deg: 45.0,
            start_arc_max_deg: 135.0,
        }
    }
}

impl Default for Scroll {
    fn default() -> Self {
        Self {
            enable: true,
            reverse_vertical: false,
            horizontal_enable: false,
            reverse_horizontal: false,
            sensitivity: -1,
            horizontal_start: 2,
            horizontal_end: 6,
        }
    }
}

impl Default for Dial {
    fn default() -> Self {
        Self {
            enable: true,
            modifiers: vec!["super".to_string(), "alt".to_string()],
            detent_deg: 15.0,
            emit_wheel: false,
        }
    }
}

impl Default for Ipc {
    fn default() -> Self {
        Self {
            enable: true,
            socket_path: None,
        }
    }
}

impl Default for Log {
    fn default() -> Self {
        Self {
            level: "info".to_string(),
        }
    }
}

impl Config {
    /// Missing files load defaults.  A present but unreadable/malformed file
    /// is an error: silently replacing a user's broken config is worse than
    /// refusing to start.
    pub fn load(path: &Path) -> Result<Self> {
        let (config, _) = Self::load_with_source(path)?;
        Ok(config)
    }

    /// Like [`Self::load`], also returning `true` when loaded from an existing
    /// file and `false` when falling back to defaults because the file is absent.
    pub fn load_with_source(path: &Path) -> Result<(Self, bool)> {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(source) if source.kind() == std::io::ErrorKind::NotFound => {
                let config = Self::default();
                config.validate()?;
                return Ok((config, false));
            }
            Err(source) => {
                return Err(Error::ConfigIo {
                    path: path.to_path_buf(),
                    source,
                });
            }
        };

        let config: Config = toml::from_str(&text).map_err(|source| Error::ConfigParse {
            path: path.to_path_buf(),
            source,
        })?;
        config.validate()?;
        Ok((config, true))
    }

    pub fn validate(&self) -> Result<()> {
        if self.device.name.trim().is_empty() {
            return Err(Error::range("device.name", "empty", "non-empty substring"));
        }
        if !(1..=2).contains(&self.filter.max_fingers) {
            return Err(Error::range(
                "filter.max_fingers",
                self.filter.max_fingers,
                "1..=2",
            ));
        }
        if self.filter.palm_pressure < 0 {
            return Err(Error::range(
                "filter.palm_pressure",
                self.filter.palm_pressure,
                ">= 0",
            ));
        }
        if self.filter.palm_major < 0 {
            return Err(Error::range(
                "filter.palm_major",
                self.filter.palm_major,
                ">= 0",
            ));
        }
        if !self.zones.outer_ring_min_mm.is_finite() || self.zones.outer_ring_min_mm < 0.0 {
            return Err(Error::range(
                "zones.outer_ring_min_mm",
                self.zones.outer_ring_min_mm,
                "finite and >= 0.0",
            ));
        }
        if !self.zones.resolution_per_mm.is_finite() || self.zones.resolution_per_mm <= 0.0 {
            return Err(Error::range(
                "zones.resolution_per_mm",
                self.zones.resolution_per_mm,
                "finite and > 0.0",
            ));
        }
        if !self.zones.start_arc_min_deg.is_finite()
            || !(0.0..=360.0).contains(&self.zones.start_arc_min_deg)
        {
            return Err(Error::range(
                "zones.start_arc_min_deg",
                self.zones.start_arc_min_deg,
                "0.0..=360.0",
            ));
        }
        if !self.zones.start_arc_max_deg.is_finite()
            || !(0.0..=360.0).contains(&self.zones.start_arc_max_deg)
        {
            return Err(Error::range(
                "zones.start_arc_max_deg",
                self.zones.start_arc_max_deg,
                "0.0..=360.0",
            ));
        }
        if !(-2..=2).contains(&self.scroll.sensitivity) {
            return Err(Error::range(
                "scroll.sensitivity",
                self.scroll.sensitivity,
                "-2..=2",
            ));
        }
        if !(0..=15).contains(&self.scroll.horizontal_start) {
            return Err(Error::range(
                "scroll.horizontal_start",
                self.scroll.horizontal_start,
                "0..=15",
            ));
        }
        if !(0..=15).contains(&self.scroll.horizontal_end) {
            return Err(Error::range(
                "scroll.horizontal_end",
                self.scroll.horizontal_end,
                "0..=15",
            ));
        }
        if !self.dial.detent_deg.is_finite() || self.dial.detent_deg <= 0.0 {
            return Err(Error::range(
                "dial.detent_deg",
                self.dial.detent_deg,
                "finite and > 0.0",
            ));
        }
        if self.log.level.trim().is_empty() {
            return Err(Error::range("log.level", "empty", "non-empty tracing level"));
        }
        Ok(())
    }

    pub fn default_path() -> PathBuf {
        if let Some(dir) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(dir)
                .join("sv8-wheelpad")
                .join("config.toml");
        }
        PathBuf::from(std::env::var_os("HOME").unwrap_or_else(|| ".".into()))
            .join(".config")
            .join("sv8-wheelpad")
            .join("config.toml")
    }

    /// Resolve the configured socket path, falling back to the per-user
    /// runtime directory.  `XDG_RUNTIME_DIR` is intentionally preferred: the
    /// socket is user-private and must not live in a world-writable location
    /// when a proper runtime directory exists.
    pub fn socket_path(&self) -> PathBuf {
        if let Some(path) = &self.ipc.socket_path {
            return path.clone();
        }
        if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
            return PathBuf::from(dir).join("sv8-wheelpad.sock");
        }
        let uid = unsafe { libc::geteuid() };
        std::env::temp_dir().join(format!("sv8-wheelpad-{uid}.sock"))
    }
}
