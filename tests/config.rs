use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use sv8_wheelpad::config::Config;

static NEXT_TEMP_DIR: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new() -> Self {
        let id = NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "sv8-wheelpad-config-test-{}-{id}",
            std::process::id()
        ));
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn assert_invalid(config: Config, needle: &str) {
    let error = config.validate().unwrap_err().to_string();
    assert!(
        error.contains(needle),
        "expected {needle:?} in validation error, got {error:?}"
    );
}

#[test]
fn defaults_are_valid_and_expected() {
    let config = Config::default();
    config.validate().unwrap();

    assert_eq!(config.device.name, "Synaptics TM3136-020");
    assert!(config.device.path.is_none());
    assert_eq!(
        config.device.keyboard_name.as_deref(),
        Some("AT Translated Set 2 keyboard")
    );

    assert_eq!(config.filter.palm_pressure, 120);
    assert_eq!(config.filter.palm_major, 12);
    assert!(config.filter.boundary_guard);
    assert!(config.filter.disable_pinch);
    assert_eq!(config.filter.max_fingers, 2);

    assert_eq!(config.zones.outer_ring_min_mm, 10.0);
    assert_eq!(config.zones.resolution_per_mm, 20.0);
    assert!(!config.zones.start_arc_enable);
    assert_eq!(config.zones.start_arc_min_deg, 45.0);
    assert_eq!(config.zones.start_arc_max_deg, 135.0);

    assert!(config.scroll.enable);
    assert!(!config.scroll.reverse_vertical);
    assert!(!config.scroll.horizontal_enable);
    assert!(!config.scroll.reverse_horizontal);
    assert_eq!(config.scroll.sensitivity, -1);
    assert_eq!(config.scroll.horizontal_start, 2);
    assert_eq!(config.scroll.horizontal_end, 6);

    assert!(config.dial.enable);
    assert_eq!(config.dial.modifiers, ["super", "alt"]);
    assert_eq!(config.dial.detent_deg, 15.0);
    assert!(!config.dial.emit_wheel);

    assert!(config.ipc.enable);
    assert!(config.ipc.socket_path.is_none());
    assert_eq!(config.log.level, "info");
}

#[test]
fn missing_file_loads_defaults() {
    let temp = TempDir::new();
    let loaded = Config::load(&temp.path().join("missing.toml")).unwrap();
    let defaults = Config::default();

    assert_eq!(loaded.device.name, defaults.device.name);
    assert_eq!(loaded.filter.max_fingers, defaults.filter.max_fingers);
    assert_eq!(
        loaded.zones.outer_ring_min_mm,
        defaults.zones.outer_ring_min_mm
    );
    assert_eq!(loaded.scroll.sensitivity, defaults.scroll.sensitivity);
    assert_eq!(loaded.dial.modifiers, defaults.dial.modifiers);
    assert_eq!(loaded.ipc.enable, defaults.ipc.enable);
    assert_eq!(loaded.log.level, defaults.log.level);
}

#[test]
fn partial_file_overrides_only_present_values() {
    let temp = TempDir::new();
    let path = temp.path().join("config.toml");
    fs::write(
        &path,
        r#"
[device]
name = "Test Pad"

[filter]
max_fingers = 1
palm_pressure = 99

[scroll]
sensitivity = 2
reverse_vertical = true

[dial]
detent_deg = 30.0
modifiers = ["ctrl"]
"#,
    )
    .unwrap();

    let config = Config::load(&path).unwrap();
    config.validate().unwrap();

    assert_eq!(config.device.name, "Test Pad");
    assert_eq!(
        config.device.keyboard_name.as_deref(),
        Some("AT Translated Set 2 keyboard")
    );
    assert_eq!(config.filter.max_fingers, 1);
    assert_eq!(config.filter.palm_pressure, 99);
    assert_eq!(config.filter.palm_major, 12);

    assert_eq!(config.scroll.sensitivity, 2);
    assert!(config.scroll.reverse_vertical);
    assert!(!config.scroll.horizontal_enable);
    assert_eq!(config.scroll.horizontal_start, 2);

    assert_eq!(config.dial.detent_deg, 30.0);
    assert_eq!(config.dial.modifiers, ["ctrl"]);
    assert!(!config.dial.emit_wheel);

    assert_eq!(config.zones.outer_ring_min_mm, 10.0);
    assert_eq!(config.zones.resolution_per_mm, 20.0);
    assert!(!config.zones.start_arc_enable);
    assert_eq!(config.zones.start_arc_min_deg, 45.0);
    assert_eq!(config.zones.start_arc_max_deg, 135.0);
    assert!(config.ipc.enable);
}

#[test]
fn malformed_and_unknown_fields_fail_to_load() {
    let temp = TempDir::new();
    let path = temp.path().join("config.toml");

    fs::write(&path, "this is not toml").unwrap();
    let error = Config::load(&path).unwrap_err().to_string();
    assert!(
        error.contains("cannot parse config"),
        "unexpected error: {error}"
    );

    fs::write(&path, "[scroll]\nunknown_option = 1\n").unwrap();
    let error = Config::load(&path).unwrap_err().to_string();
    assert!(
        error.contains("cannot parse config"),
        "unexpected error: {error}"
    );

    fs::write(&path, "[unknown_section]\nvalue = 1\n").unwrap();
    assert!(Config::load(&path).is_err());
}

#[test]
fn validation_rejects_out_of_range_values() {
    let mut config = Config::default();
    config.filter.max_fingers = 0;
    assert_invalid(config, "filter.max_fingers");

    let mut config = Config::default();
    config.filter.max_fingers = 3;
    assert_invalid(config, "filter.max_fingers");

    let mut config = Config::default();
    config.filter.palm_pressure = -1;
    assert_invalid(config, "filter.palm_pressure");

    let mut config = Config::default();
    config.filter.palm_major = -1;
    assert_invalid(config, "filter.palm_major");

    let mut config = Config::default();
    config.zones.outer_ring_min_mm = -0.5;
    assert_invalid(config, "zones.outer_ring_min_mm");

    let mut config = Config::default();
    config.zones.outer_ring_min_mm = f64::NAN;
    assert_invalid(config, "zones.outer_ring_min_mm");

    let mut config = Config::default();
    config.zones.resolution_per_mm = 0.0;
    assert_invalid(config, "zones.resolution_per_mm");

    let mut config = Config::default();
    config.zones.start_arc_min_deg = -1.0;
    assert_invalid(config, "zones.start_arc_min_deg");

    let mut config = Config::default();
    config.zones.start_arc_max_deg = 400.0;
    assert_invalid(config, "zones.start_arc_max_deg");

    let mut config = Config::default();
    config.scroll.sensitivity = 3;
    assert_invalid(config, "scroll.sensitivity");

    let mut config = Config::default();
    config.scroll.horizontal_start = 16;
    assert_invalid(config, "scroll.horizontal_start");

    let mut config = Config::default();
    config.scroll.horizontal_end = 16;
    assert_invalid(config, "scroll.horizontal_end");

    let mut config = Config::default();
    config.dial.detent_deg = 0.0;
    assert_invalid(config, "dial.detent_deg");

    let mut config = Config::default();
    config.device.name = "   ".to_string();
    assert_invalid(config, "device.name");

    let mut config = Config::default();
    config.log.level.clear();
    assert_invalid(config, "log.level");
}

#[test]
fn explicit_socket_path_wins_over_runtime_directory() {
    let mut config = Config::default();
    config.ipc.socket_path = Some(PathBuf::from("/run/user/1234/custom.sock"));
    assert_eq!(
        config.socket_path(),
        PathBuf::from("/run/user/1234/custom.sock")
    );
}
