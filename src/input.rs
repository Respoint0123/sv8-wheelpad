//! OS-facing input adapters.
//!
//! `sv8-wheelpad` owns the physical touchpad exclusively, so all touch and
//! button state is assembled here into immutable [`PhysicalFrame`] values.
//! The keyboard is only observed (never grabbed) and only for modifiers.

use std::os::fd::{AsRawFd, RawFd};
use std::path::{Path, PathBuf};
use std::time::Instant;

use evdev::{AbsoluteAxisType, BusType, Device, EventType, InputEvent, Key};
use tracing::{info, warn};

use crate::error::{Error, Result};
use crate::filter::{Buttons, PhysicalFrame, Slot, MAX_MT_SLOTS};
use crate::fsm::ModifierFlags;

pub use crate::filter::MAX_MT_SLOTS as MAX_SLOTS;
pub use crate::filter::{Buttons as PhysicalButtons, PhysicalFrame as Frame};

const TOUCHPAD_EXCLUSIONS: [&str; 2] = ["(sv8-wheelpad)", "(letsnote-wheelpad)"];

pub struct InputDevice {
    device: Device,
    pub abs_x_min: i32,
    pub abs_x_max: i32,
    pub abs_y_min: i32,
    pub abs_y_max: i32,
    pub resolution_x: i32,
    pub resolution_y: i32,
    slots: [Slot; MAX_MT_SLOTS],
    current_slot: usize,
    buttons: Buttons,
    started: Instant,
}

impl Drop for InputDevice {
    fn drop(&mut self) {
        // The kernel releases the grab on close, but doing it explicitly here
        // makes teardown deterministic during unwinding and signal shutdown.
        let _ = self.device.ungrab();
    }
}

impl InputDevice {
    pub fn open(path: &Path) -> Result<Self> {
        let device = Device::open(path).map_err(|source| Error::EvdevOpen {
            path: path.to_path_buf(),
            source,
        })?;

        let abs = device.supported_absolute_axes();
        let keys = device.supported_keys();
        let has_x = abs.is_some_and(|set| set.contains(AbsoluteAxisType::ABS_MT_POSITION_X));
        let has_y = abs.is_some_and(|set| set.contains(AbsoluteAxisType::ABS_MT_POSITION_Y));
        let has_touch = keys.is_some_and(|set| set.contains(Key::BTN_TOUCH));
        if !has_x {
            return Err(Error::EvdevMissingCap {
                path: path.to_path_buf(),
                capability: "ABS_MT_POSITION_X",
            });
        }
        if !has_y {
            return Err(Error::EvdevMissingCap {
                path: path.to_path_buf(),
                capability: "ABS_MT_POSITION_Y",
            });
        }
        if !has_touch {
            return Err(Error::EvdevMissingCap {
                path: path.to_path_buf(),
                capability: "BTN_TOUCH",
            });
        }

        let abs_state = device
            .get_abs_state()
            .map_err(|source| Error::EvdevRead { source })?;
        let x = abs_state[AbsoluteAxisType::ABS_MT_POSITION_X.0 as usize];
        let y = abs_state[AbsoluteAxisType::ABS_MT_POSITION_Y.0 as usize];

        Ok(Self {
            device,
            abs_x_min: x.minimum,
            abs_x_max: x.maximum,
            abs_y_min: y.minimum,
            abs_y_max: y.maximum,
            resolution_x: x.resolution,
            resolution_y: y.resolution,
            slots: [Slot::default(); MAX_MT_SLOTS],
            current_slot: 0,
            buttons: Buttons::default(),
            started: Instant::now(),
        })
    }

    pub fn find_touchpad(name_substring: &str) -> Result<PathBuf> {
        for (path, device) in evdev::enumerate() {
            if device.input_id().bus_type() == BusType::BUS_VIRTUAL {
                continue;
            }
            let Some(name) = device.name() else {
                continue;
            };
            if TOUCHPAD_EXCLUSIONS
                .iter()
                .any(|suffix| name.contains(suffix))
            {
                continue;
            }
            if name.contains(name_substring) {
                return Ok(path);
            }
        }
        Err(Error::DeviceNotFound {
            name: name_substring.to_string(),
        })
    }

    pub fn device(&self) -> &Device {
        &self.device
    }

    pub fn center(&self) -> (i32, i32) {
        (
            (self.abs_x_min + self.abs_x_max) / 2,
            (self.abs_y_min + self.abs_y_max) / 2,
        )
    }

    pub fn grab(&mut self) -> Result<()> {
        self.device.grab().map_err(|source| Error::Grab { source })
    }

    pub fn as_raw_fd(&self) -> RawFd {
        self.device.as_raw_fd()
    }

    pub fn now_ms(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }

    /// Drain the kernel queue and return every complete SYN_REPORT-bounded
    /// frame.  Call only after poll reports the descriptor readable.
    pub fn poll_frames(&mut self) -> Result<Vec<PhysicalFrame>> {
        let events: Vec<InputEvent> = self
            .device
            .fetch_events()
            .map_err(|source| Error::EvdevRead { source })?
            .collect();

        let mut frames = Vec::new();
        for event in events {
            match event.event_type() {
                EventType::ABSOLUTE => self.apply_absolute(event.code(), event.value()),
                EventType::KEY => self.apply_key(event.code(), event.value()),
                EventType::SYNCHRONIZATION if event.code() == 0 => {
                    frames.push(self.assemble());
                }
                EventType::SYNCHRONIZATION if event.code() == 3 => {
                    // SYN_DROPPED: kernel event queue overflowed; clear local slot
                    // and button state and emit an empty frame to avoid stuck contacts.
                    warn!("evdev SYN_DROPPED; resetting physical slot state");
                    self.slots = [Slot::default(); MAX_MT_SLOTS];
                    self.buttons = Buttons::default();
                    frames.push(self.assemble());
                }
                _ => {}
            }
        }
        Ok(frames)
    }

    fn apply_absolute(&mut self, code: u16, value: i32) {
        let axis = AbsoluteAxisType(code);
        match axis {
            AbsoluteAxisType::ABS_MT_SLOT if (0..MAX_MT_SLOTS as i32).contains(&value) => {
                self.current_slot = value as usize;
            }
            AbsoluteAxisType::ABS_MT_TRACKING_ID => {
                self.slots[self.current_slot].tracking_id = value;
            }
            AbsoluteAxisType::ABS_MT_POSITION_X => {
                self.slots[self.current_slot].x = value;
            }
            AbsoluteAxisType::ABS_MT_POSITION_Y => {
                self.slots[self.current_slot].y = value;
            }
            AbsoluteAxisType::ABS_MT_PRESSURE => {
                self.slots[self.current_slot].pressure = value;
            }
            AbsoluteAxisType::ABS_MT_TOUCH_MAJOR => {
                self.slots[self.current_slot].major = value;
            }
            AbsoluteAxisType::ABS_MT_TOUCH_MINOR => {
                self.slots[self.current_slot].minor = value;
            }
            _ => {}
        }
    }

    fn apply_key(&mut self, code: u16, value: i32) {
        match Key::new(code) {
            Key::BTN_TOUCH => self.buttons.touch = value != 0,
            Key::BTN_LEFT => self.buttons.left = value != 0,
            Key::BTN_RIGHT => self.buttons.right = value != 0,
            _ => {}
        }
    }

    fn assemble(&mut self) -> PhysicalFrame {
        PhysicalFrame {
            ts_ms: self.started.elapsed().as_millis() as u64,
            slots: self.slots,
            buttons: self.buttons,
        }
    }
}

pub struct ModifierTracker {
    device: Device,
    left_super: bool,
    right_super: bool,
    left_alt: bool,
    right_alt: bool,
    left_ctrl: bool,
    right_ctrl: bool,
    left_shift: bool,
    right_shift: bool,
}

impl ModifierTracker {
    /// A missing or unreadable keyboard is not fatal: the daemon simply runs
    /// without hardware modifier detection.  The device is opened read-only
    /// and is never grabbed.
    pub fn open(name_substring: &str) -> Result<Option<Self>> {
        let mut candidate = None;
        for (path, device) in evdev::enumerate() {
            if device
                .name()
                .is_some_and(|name| name.contains(name_substring))
            {
                candidate = Some(path);
                break;
            }
        }
        let Some(path) = candidate else {
            info!("keyboard {name_substring:?} not found; modifier tracking disabled");
            return Ok(None);
        };
        match Device::open(&path) {
            Ok(device) => {
                info!(path = %path.display(), "keyboard modifier tracker opened read-only");
                Ok(Some(Self {
                    device,
                    left_super: false,
                    right_super: false,
                    left_alt: false,
                    right_alt: false,
                    left_ctrl: false,
                    right_ctrl: false,
                    left_shift: false,
                    right_shift: false,
                }))
            }
            Err(error) => {
                warn!(path = %path.display(), %error, "keyboard unavailable; modifier tracking disabled");
                Ok(None)
            }
        }
    }

    pub fn as_raw_fd(&self) -> RawFd {
        self.device.as_raw_fd()
    }

    pub fn update(&mut self) -> Result<()> {
        let events: Vec<InputEvent> = self
            .device
            .fetch_events()
            .map_err(|source| Error::EvdevRead { source })?
            .collect();
        for event in events {
            if event.event_type() != EventType::KEY {
                continue;
            }
            let pressed = event.value() != 0;
            match Key::new(event.code()) {
                Key::KEY_LEFTMETA => self.left_super = pressed,
                Key::KEY_RIGHTMETA => self.right_super = pressed,
                Key::KEY_LEFTALT => self.left_alt = pressed,
                Key::KEY_RIGHTALT => self.right_alt = pressed,
                Key::KEY_LEFTCTRL => self.left_ctrl = pressed,
                Key::KEY_RIGHTCTRL => self.right_ctrl = pressed,
                Key::KEY_LEFTSHIFT => self.left_shift = pressed,
                Key::KEY_RIGHTSHIFT => self.right_shift = pressed,
                _ => {}
            }
        }
        Ok(())
    }

    pub fn flags(&self) -> ModifierFlags {
        ModifierFlags {
            super_key: self.left_super || self.right_super,
            alt: self.left_alt || self.right_alt,
            ctrl: self.left_ctrl || self.right_ctrl,
            shift: self.left_shift || self.right_shift,
        }
    }
}
