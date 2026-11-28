use std::io;
use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("cannot read config {path:?}: {source}")]
    ConfigIo { path: PathBuf, source: io::Error },

    #[error("cannot parse config {path:?}: {source}")]
    ConfigParse {
        path: PathBuf,
        source: toml::de::Error,
    },

    #[error("invalid config value {key} = {value}; expected {expected}")]
    ConfigRange {
        key: &'static str,
        value: String,
        expected: &'static str,
    },

    #[error("no touchpad matching {name:?} (set device.path or --device to override)")]
    DeviceNotFound { name: String },

    #[error("cannot open evdev device {path:?}: {source}")]
    EvdevOpen { path: PathBuf, source: io::Error },

    #[error("evdev device {path:?} lacks required capability {capability}")]
    EvdevMissingCap {
        path: PathBuf,
        capability: &'static str,
    },

    #[error("evdev read failed: {source}")]
    EvdevRead { source: io::Error },

    #[error("EVIOCGRAB failed: {source}")]
    Grab { source: io::Error },

    #[error("/dev/uinput is unavailable (try: sudo modprobe uinput)")]
    UinputMissing,

    #[error("uinput device creation failed: {source}")]
    UinputCreate { source: io::Error },

    #[error("uinput event write failed: {source}")]
    UinputWrite { source: io::Error },

    #[error("IPC socket {path:?}: {source}")]
    Ipc { path: PathBuf, source: io::Error },

    #[error("poll failed: {source}")]
    Poll { source: nix::errno::Errno },

    #[error("signal setup failed: {source}")]
    Signal { source: nix::errno::Errno },

    #[error("monotonic clock unavailable")]
    Clock,
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub fn range(key: &'static str, value: impl std::fmt::Display, expected: &'static str) -> Self {
        Self::ConfigRange {
            key,
            value: value.to_string(),
            expected,
        }
    }
}
