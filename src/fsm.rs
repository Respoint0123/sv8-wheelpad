//! Pure gesture state machine.
//!
//! Scrolling reuses the proven incremental chord-angle detector: each
//! accepted movement contributes one chord-direction delta, deltas are
//! averaged over a short window, and whole ±2π accumulator crossings become
//! one wheel notch.  Dialing integrates the polar angle around the pad centre
//! and converts it into discrete detents.

use std::collections::VecDeque;
use std::f64::consts::PI;
use std::str::FromStr;

use crate::config::Config;
use crate::filter::{FilteredFrame, TouchSample};

const PI2: f64 = 2.0 * PI;

pub const HI_RES_STEP: i32 = 120;
pub const TRIGGER_ANGLE: f64 = PI / 18.0;
pub const NOISE_REJECT_ANGLE: f64 = PI / 9.0;
pub const ZONE_RADIANS: f64 = PI / 8.0;
pub const SAMPLE_DEADBAND_SQ: i64 = 400;
pub const SENSITIVITY_TABLE: [i32; 5] = [10, 14, 20, 28, 40];
pub const DELTA_WINDOW_SIZE: usize = 4;
pub const STATIONARY_EXIT_FRAMES: u32 = 40;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModeOverride {
    #[default]
    Auto,
    Pointer,
    Scroll,
    Dial,
}

impl ModeOverride {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Pointer => "pointer",
            Self::Scroll => "scroll",
            Self::Dial => "dial",
        }
    }
}

impl std::fmt::Display for ModeOverride {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ModeOverride {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.to_ascii_lowercase().as_str() {
            "auto" => Ok(Self::Auto),
            "pointer" => Ok(Self::Pointer),
            "scroll" => Ok(Self::Scroll),
            "dial" => Ok(Self::Dial),
            other => Err(format!("unknown mode {other:?}")),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GestureMode {
    Scroll,
    Dial,
}

impl GestureMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Scroll => "scroll",
            Self::Dial => "dial",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FsmState {
    Idle,
    Contact,
    Moving { engage_start: TouchSample },
    Scrolling,
    Dialing,
    Debounce,
}

impl FsmState {
    pub fn name(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Contact => "contact",
            Self::Moving { .. } => "moving",
            Self::Scrolling => "scrolling",
            Self::Dialing => "dialing",
            Self::Debounce => "debounce",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ModifierFlags {
    pub super_key: bool,
    pub alt: bool,
    pub ctrl: bool,
    pub shift: bool,
}

impl ModifierFlags {
    pub fn is_active(self, name: &str) -> bool {
        match name.to_ascii_lowercase().as_str() {
            "super" | "meta" | "logo" => self.super_key,
            "alt" | "option" => self.alt,
            "ctrl" | "control" => self.ctrl,
            "shift" => self.shift,
            _ => false,
        }
    }

    pub fn matches(self, required: &[String]) -> bool {
        required.iter().all(|name| self.is_active(name))
    }

    pub fn active_names(self) -> Vec<String> {
        let mut names = Vec::new();
        if self.super_key {
            names.push("super".to_string());
        }
        if self.alt {
            names.push("alt".to_string());
        }
        if self.ctrl {
            names.push("ctrl".to_string());
        }
        if self.shift {
            names.push("shift".to_string());
        }
        names
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GestureEventKind {
    Start,
    Update,
    End,
}

impl GestureEventKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Start => "gesture_start",
            Self::Update => "gesture_update",
            Self::End => "gesture_end",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quadrant {
    N,
    E,
    S,
    W,
}

impl Quadrant {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::N => "N",
            Self::E => "E",
            Self::S => "S",
            Self::W => "W",
        }
    }
}

#[derive(Clone, Debug)]
pub struct GestureEvent {
    pub ts_ms: u64,
    pub event: GestureEventKind,
    pub mode: GestureMode,
    pub state: FsmState,
    pub theta_deg: f64,
    pub dtheta_deg: f64,
    pub omega_deg_s: f64,
    pub detent: i32,
    pub r_mm: f64,
    pub quadrant: Quadrant,
    pub mods: ModifierFlags,
    pub fingers: u8,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WheelDelta {
    pub vertical_hi_res: i32,
    pub horizontal_hi_res: i32,
}

impl WheelDelta {
    pub fn is_zero(self) -> bool {
        self.vertical_hi_res == 0 && self.horizontal_hi_res == 0
    }
}

#[derive(Clone, Debug, Default)]
pub struct FsmOutput {
    pub synthetic_lift: bool,
    pub wheel: WheelDelta,
    pub events: Vec<GestureEvent>,
}

#[derive(Clone, Debug)]
pub struct FsmConfig {
    pub center_x: i32,
    pub center_y: i32,
    pub outer_ring_units: f64,
    pub resolution_per_mm: f64,
    pub start_arc_enable: bool,
    pub start_arc_min_deg: f64,
    pub start_arc_max_deg: f64,
    pub scroll_enable: bool,
    pub reverse_vertical: bool,
    pub horizontal_enable: bool,
    pub reverse_horizontal: bool,
    pub sensitivity: i32,
    pub horizontal_start: i32,
    pub horizontal_end: i32,
    pub dial_enable: bool,
    pub dial_modifiers: Vec<String>,
    pub detent_deg: f64,
    pub emit_wheel: bool,
}

impl FsmConfig {
    pub fn from_config(
        config: &Config,
        min_x: i32,
        max_x: i32,
        min_y: i32,
        max_y: i32,
        hardware_resolution_per_mm: Option<f64>,
    ) -> Self {
        let resolution = hardware_resolution_per_mm
            .filter(|value| value.is_finite() && *value > 0.0)
            .unwrap_or(config.zones.resolution_per_mm);
        Self {
            center_x: (min_x + max_x) / 2,
            center_y: (min_y + max_y) / 2,
            outer_ring_units: config.zones.outer_ring_min_mm * resolution,
            resolution_per_mm: resolution,
            start_arc_enable: config.zones.start_arc_enable,
            start_arc_min_deg: config.zones.start_arc_min_deg,
            start_arc_max_deg: config.zones.start_arc_max_deg,
            scroll_enable: config.scroll.enable,
            reverse_vertical: config.scroll.reverse_vertical,
            horizontal_enable: config.scroll.horizontal_enable,
            reverse_horizontal: config.scroll.reverse_horizontal,
            sensitivity: config.scroll.sensitivity,
            horizontal_start: config.scroll.horizontal_start,
            horizontal_end: config.scroll.horizontal_end,
            dial_enable: config.dial.enable,
            dial_modifiers: config.dial.modifiers.clone(),
            detent_deg: config.dial.detent_deg,
            emit_wheel: config.dial.emit_wheel,
        }
    }

    pub fn effective_mode(&self, mode: ModeOverride, mods: ModifierFlags) -> ModeOverride {
        match mode {
            ModeOverride::Auto => {
                if self.dial_enable && mods.matches(&self.dial_modifiers) {
                    ModeOverride::Dial
                } else {
                    ModeOverride::Scroll
                }
            }
            other => other,
        }
    }
}

/// Incremental chord-angle accumulator, preserved from the reference driver.
pub struct CircularDetector {
    last_stored: Option<TouchSample>,
    last_angle: Option<f64>,
    pending_delta: Option<f64>,
    delta_window: VecDeque<f64>,
    accumulator: f64,
}

impl Default for CircularDetector {
    fn default() -> Self {
        Self::new()
    }
}

impl CircularDetector {
    pub fn new() -> Self {
        Self {
            last_stored: None,
            last_angle: None,
            pending_delta: None,
            delta_window: VecDeque::with_capacity(DELTA_WINDOW_SIZE),
            accumulator: 0.0,
        }
    }

    pub fn on_gesture_start(&mut self) {
        self.last_stored = None;
        self.last_angle = None;
        self.pending_delta = None;
        self.delta_window.clear();
        self.accumulator = 0.0;
    }

    pub fn push_if_moved(&mut self, sample: TouchSample) -> bool {
        let Some(previous) = self.last_stored else {
            self.last_stored = Some(sample);
            return true;
        };
        let dx = (sample.x - previous.x) as i64;
        let dy = (sample.y - previous.y) as i64;
        if dx * dx + dy * dy <= SAMPLE_DEADBAND_SQ {
            return false;
        }
        self.last_stored = Some(sample);

        let angle = (dy as f64).atan2(dx as f64);
        let delta = match self.last_angle {
            Some(previous_angle) => wrap_angle(angle - previous_angle),
            None => 0.0,
        };
        self.last_angle = Some(angle);
        self.pending_delta = Some(delta);
        true
    }

    fn consume_average(&mut self) -> Option<f64> {
        let delta = self.pending_delta.take()?;
        if delta.abs() > NOISE_REJECT_ANGLE {
            return None;
        }
        if self.delta_window.len() == DELTA_WINDOW_SIZE {
            self.delta_window.pop_back();
        }
        self.delta_window.push_front(delta);
        Some(self.delta_window.iter().sum::<f64>() / self.delta_window.len() as f64)
    }

    pub fn step(&mut self, sensitivity: i32) -> i32 {
        if let Some(average) = self.consume_average() {
            let index = (sensitivity.clamp(-2, 2) + 2) as usize;
            self.accumulator += SENSITIVITY_TABLE[index] as f64 * average;
        }

        let mut ticks = 0;
        while self.accumulator > PI {
            self.accumulator -= PI2;
            ticks -= 1;
        }
        while self.accumulator < -PI {
            self.accumulator += PI2;
            ticks += 1;
        }
        ticks
    }

    /// Accumulate chord-angle curvature continuously into sub-notch hi-res wheel units.
    pub fn step_hi_res(&mut self, sensitivity: i32) -> i32 {
        if let Some(average) = self.consume_average() {
            let index = (sensitivity.clamp(-2, 2) + 2) as usize;
            // Positive clockwise curvature (screen-Y-down) -> negative hi-res (scroll down).
            self.accumulator +=
                -(SENSITIVITY_TABLE[index] as f64 * average / PI2) * HI_RES_STEP as f64;
        }
        let hi_res = self.accumulator.trunc() as i32;
        self.accumulator -= hi_res as f64;
        hi_res
    }

    #[doc(hidden)]
    pub fn set_accumulator_for_test(&mut self, value: f64) {
        self.accumulator = value;
    }
}

#[derive(Clone, Copy, Debug)]
struct UpdateGeometry {
    theta_rad: f64,
    dtheta_deg: f64,
    omega_deg_s: f64,
    detent: i32,
}

pub struct Fsm {
    state: FsmState,
    mode_override: ModeOverride,
    detector: CircularDetector,
    stationary_frames: u32,
    last_polar: Option<f64>,
    last_update_ts: Option<u64>,
    last_theta_rad: f64,
    last_r_mm: f64,
    dial_accum_deg: f64,
}

impl Default for Fsm {
    fn default() -> Self {
        Self::new()
    }
}

impl Fsm {
    pub fn new() -> Self {
        Self {
            state: FsmState::Idle,
            mode_override: ModeOverride::Auto,
            detector: CircularDetector::new(),
            stationary_frames: 0,
            last_polar: None,
            last_update_ts: None,
            last_theta_rad: 0.0,
            last_r_mm: 0.0,
            dial_accum_deg: 0.0,
        }
    }

    pub fn state(&self) -> FsmState {
        self.state
    }

    pub fn mode_override(&self) -> ModeOverride {
        self.mode_override
    }

    pub fn set_mode_override(&mut self, mode: ModeOverride) {
        self.mode_override = mode;
    }

    pub fn effective_mode(&self, config: &FsmConfig, mods: ModifierFlags) -> ModeOverride {
        config.effective_mode(self.mode_override, mods)
    }

    pub fn suppresses_touch(&self) -> bool {
        matches!(self.state, FsmState::Scrolling | FsmState::Dialing)
    }

    pub fn is_gesture(&self) -> bool {
        matches!(self.state, FsmState::Scrolling | FsmState::Dialing)
    }

    pub fn step(
        &mut self,
        frame: &FilteredFrame,
        config: &FsmConfig,
        mods: ModifierFlags,
    ) -> FsmOutput {
        let mut out = FsmOutput::default();
        let effective = self.effective_mode(config, mods);

        if frame.finger_count >= 2 {
            if self.is_gesture() {
                self.finish_gesture(frame.ts_ms, frame, mods, &mut out);
                self.state = FsmState::Debounce;
            } else if self.state == FsmState::Debounce {
                self.state = FsmState::Idle;
            } else {
                self.state = FsmState::Idle;
            }
            self.reset_gesture_tracking();
            return out;
        }

        let enabled = match effective {
            ModeOverride::Pointer => false,
            ModeOverride::Scroll => config.scroll_enable,
            ModeOverride::Dial => config.dial_enable,
            ModeOverride::Auto => false,
        };
        if !enabled {
            if self.is_gesture() {
                self.finish_gesture(frame.ts_ms, frame, mods, &mut out);
                self.state = if frame.contact {
                    FsmState::Contact
                } else {
                    FsmState::Debounce
                };
            } else {
                self.state = FsmState::Idle;
            }
            self.reset_gesture_tracking();
            return out;
        }

        if (matches!(self.state, FsmState::Scrolling) && effective != ModeOverride::Scroll)
            || (matches!(self.state, FsmState::Dialing) && effective != ModeOverride::Dial)
        {
            self.finish_gesture(frame.ts_ms, frame, mods, &mut out);
            self.state = if frame.contact {
                FsmState::Contact
            } else {
                FsmState::Debounce
            };
            self.reset_gesture_tracking();
            return out;
        }

        if self.state == FsmState::Debounce {
            self.state = FsmState::Idle;
            return out;
        }

        if !frame.contact {
            match self.state {
                FsmState::Scrolling | FsmState::Dialing => {
                    self.finish_gesture(frame.ts_ms, frame, mods, &mut out);
                    self.state = FsmState::Debounce;
                }
                _ => self.state = FsmState::Idle,
            }
            self.reset_gesture_tracking();
            return out;
        }

        let Some(sample) = frame.primary else {
            return out;
        };

        match self.state {
            FsmState::Idle => {
                let radial_ok = radial_gate_ok(
                    config.center_x,
                    config.center_y,
                    sample,
                    config.outer_ring_units,
                );
                let arc_ok = effective != ModeOverride::Scroll
                    || !config.start_arc_enable
                    || within_angle_arc(
                        config.center_x,
                        config.center_y,
                        sample,
                        config.start_arc_min_deg,
                        config.start_arc_max_deg,
                    );
                if radial_ok && arc_ok {
                    self.state = FsmState::Moving {
                        engage_start: sample,
                    };
                } else {
                    self.state = FsmState::Contact;
                }
            }
            FsmState::Contact => {
                // Intentionally trapped until lift: crossing the radial gate
                // does not arm a gesture from the inner dead zone.
            }
            FsmState::Moving { engage_start } => {
                if !radial_gate_ok(
                    config.center_x,
                    config.center_y,
                    sample,
                    config.outer_ring_units,
                ) {
                    self.state = FsmState::Contact;
                } else if engagement_swept_angle(
                    config.center_x,
                    config.center_y,
                    engage_start,
                    sample,
                )
                .abs()
                    > TRIGGER_ANGLE
                {
                    self.begin_gesture(sample, frame, config, mods, &mut out);
                }
            }
            FsmState::Scrolling => {
                let moved = self.detector.push_if_moved(sample);
                self.stationary_frames = if moved {
                    0
                } else {
                    self.stationary_frames.saturating_add(1)
                };
                let hi_res = self.detector.step_hi_res(config.sensitivity);
                let geometry = self.geometry(sample, config, frame.ts_ms, false);
                self.last_update_ts = Some(frame.ts_ms);

                if hi_res != 0 {
                    out.wheel = scroll_wheel(hi_res, config, sample);
                }
                out.events.push(self.event(
                    GestureEventKind::Update,
                    GestureMode::Scroll,
                    self.state,
                    frame,
                    mods,
                    geometry,
                ));

                if self.stationary_frames >= STATIONARY_EXIT_FRAMES {
                    self.finish_gesture(frame.ts_ms, frame, mods, &mut out);
                    self.detector.on_gesture_start();
                    self.state = FsmState::Moving {
                        engage_start: sample,
                    };
                    self.reset_gesture_tracking();
                }
            }
            FsmState::Dialing => {
                let moved = self.detector.push_if_moved(sample);
                self.stationary_frames = if moved {
                    0
                } else {
                    self.stationary_frames.saturating_add(1)
                };
                let geometry = self.geometry(sample, config, frame.ts_ms, true);
                self.last_update_ts = Some(frame.ts_ms);

                if config.emit_wheel && geometry.detent != 0 {
                    out.wheel.vertical_hi_res = geometry.detent.saturating_mul(HI_RES_STEP);
                }

                if geometry.detent == 0 {
                    out.events.push(self.event(
                        GestureEventKind::Update,
                        GestureMode::Dial,
                        self.state,
                        frame,
                        mods,
                        geometry,
                    ));
                } else {
                    // Keep each telemetry message a discrete ±1 detent.
                    let steps = geometry.detent.unsigned_abs();
                    let sign = geometry.detent.signum();
                    let dtheta = geometry.dtheta_deg / steps as f64;
                    let omega = geometry.omega_deg_s / steps as f64;
                    for _ in 0..steps {
                        out.events.push(self.event(
                            GestureEventKind::Update,
                            GestureMode::Dial,
                            self.state,
                            frame,
                            mods,
                            UpdateGeometry {
                                detent: sign,
                                dtheta_deg: dtheta,
                                omega_deg_s: omega,
                                ..geometry
                            },
                        ));
                    }
                }

                if self.stationary_frames >= STATIONARY_EXIT_FRAMES {
                    self.finish_gesture(frame.ts_ms, frame, mods, &mut out);
                    self.detector.on_gesture_start();
                    self.state = FsmState::Moving {
                        engage_start: sample,
                    };
                    self.reset_gesture_tracking();
                }
            }
            FsmState::Debounce => {}
        }

        out
    }

    /// Force the machine back to Idle (watchdog path).  An in-flight gesture
    /// always gets a final telemetry event so clients never see a dangling
    /// `gesture_start`.
    pub fn force_idle(
        &mut self,
        ts_ms: u64,
        fingers: u8,
        mods: ModifierFlags,
    ) -> FsmOutput {
        let mut out = FsmOutput::default();
        if self.is_gesture() {
            self.push_end_event(ts_ms, self.state, fingers, mods, &mut out);
        }
        self.state = FsmState::Idle;
        self.reset_gesture_tracking();
        out
    }

    fn begin_gesture(
        &mut self,
        sample: TouchSample,
        frame: &FilteredFrame,
        config: &FsmConfig,
        mods: ModifierFlags,
        out: &mut FsmOutput,
    ) {
        self.detector.on_gesture_start();
        self.detector.push_if_moved(sample);
        self.stationary_frames = 0;
        self.last_polar = Some(polar_angle(config, sample));
        self.last_theta_rad = polar_angle(config, sample);
        self.last_r_mm = radius_mm(config, sample);
        self.last_update_ts = Some(frame.ts_ms);
        self.dial_accum_deg = 0.0;
        out.synthetic_lift = true;

        let mode = config.effective_mode(self.mode_override, mods);
        self.state = match mode {
            ModeOverride::Dial => FsmState::Dialing,
            _ => FsmState::Scrolling,
        };
        let gesture_mode = match self.state {
            FsmState::Dialing => GestureMode::Dial,
            _ => GestureMode::Scroll,
        };

        let geometry = UpdateGeometry {
            theta_rad: self.last_theta_rad,
            dtheta_deg: 0.0,
            omega_deg_s: 0.0,
            detent: 0,
        };
        out.events.push(self.event(
            GestureEventKind::Start,
            gesture_mode,
            self.state,
            frame,
            mods,
            geometry,
        ));
    }

    fn finish_gesture(
        &mut self,
        ts_ms: u64,
        frame: &FilteredFrame,
        mods: ModifierFlags,
        out: &mut FsmOutput,
    ) {
        if !self.is_gesture() {
            return;
        }
        let state = self.state;
        self.push_end_event(ts_ms, state, frame.finger_count, mods, out);
    }

    fn push_end_event(
        &mut self,
        ts_ms: u64,
        state: FsmState,
        fingers: u8,
        mods: ModifierFlags,
        out: &mut FsmOutput,
    ) {
        let mode = if state == FsmState::Dialing {
            GestureMode::Dial
        } else {
            GestureMode::Scroll
        };
        let geometry = UpdateGeometry {
            theta_rad: self.last_theta_rad,
            dtheta_deg: 0.0,
            omega_deg_s: 0.0,
            detent: 0,
        };
        out.events.push(GestureEvent {
            ts_ms,
            event: GestureEventKind::End,
            mode,
            state,
            theta_deg: normalize_degrees(geometry.theta_rad.to_degrees()),
            dtheta_deg: geometry.dtheta_deg,
            omega_deg_s: geometry.omega_deg_s,
            detent: geometry.detent,
            r_mm: self.last_r_mm,
            quadrant: quadrant(geometry.theta_rad),
            mods,
            fingers,
        });
    }

    fn geometry(
        &mut self,
        sample: TouchSample,
        config: &FsmConfig,
        ts_ms: u64,
        dial: bool,
    ) -> UpdateGeometry {
        let theta = polar_angle(config, sample);
        let previous_theta = self.last_polar.replace(theta);
        let mut delta = previous_theta
            .map(|previous| wrap_angle(theta - previous))
            .unwrap_or(0.0);
        if delta.abs() > NOISE_REJECT_ANGLE {
            delta = 0.0;
        }
        let dtheta_deg = delta.to_degrees();
        let elapsed_ms = self
            .last_update_ts
            .map(|previous| ts_ms.saturating_sub(previous))
            .unwrap_or(0);
        let omega_deg_s = if elapsed_ms > 0 {
            dtheta_deg * 1000.0 / elapsed_ms as f64
        } else {
            0.0
        };
        self.last_theta_rad = theta;
        self.last_r_mm = radius_mm(config, sample);

        let mut detent = 0;
        if dial {
            self.dial_accum_deg += dtheta_deg;
            let steps = (self.dial_accum_deg / config.detent_deg) as i32;
            if steps != 0 {
                self.dial_accum_deg -= steps as f64 * config.detent_deg;
                detent = steps;
            }
        }

        UpdateGeometry {
            theta_rad: theta,
            dtheta_deg,
            omega_deg_s,
            detent,
        }
    }

    fn event(
        &self,
        kind: GestureEventKind,
        mode: GestureMode,
        state: FsmState,
        frame: &FilteredFrame,
        mods: ModifierFlags,
        geometry: UpdateGeometry,
    ) -> GestureEvent {
        GestureEvent {
            ts_ms: frame.ts_ms,
            event: kind,
            mode,
            state,
            theta_deg: normalize_degrees(geometry.theta_rad.to_degrees()),
            dtheta_deg: geometry.dtheta_deg,
            omega_deg_s: geometry.omega_deg_s,
            detent: geometry.detent,
            r_mm: self.last_r_mm,
            quadrant: quadrant(geometry.theta_rad),
            mods,
            fingers: frame.finger_count,
        }
    }

    fn reset_gesture_tracking(&mut self) {
        self.stationary_frames = 0;
        self.last_polar = None;
        self.last_update_ts = None;
        self.dial_accum_deg = 0.0;
    }
}

pub fn wrap_angle(delta: f64) -> f64 {
    if delta > PI {
        delta - PI2
    } else if delta < -PI {
        delta + PI2
    } else {
        delta
    }
}

pub fn engagement_swept_angle(
    center_x: i32,
    center_y: i32,
    engage_start: TouchSample,
    current: TouchSample,
) -> f64 {
    let ax = (engage_start.x - center_x) as f64;
    let ay = (engage_start.y - center_y) as f64;
    let bx = (current.x - center_x) as f64;
    let by = (current.y - center_y) as f64;
    wrap_angle(by.atan2(bx) - ay.atan2(ax))
}

pub fn radial_gate_ok(center_x: i32, center_y: i32, sample: TouchSample, radius: f64) -> bool {
    let dx = (sample.x - center_x) as f64;
    let dy = (sample.y - center_y) as f64;
    dx * dx + dy * dy >= radius * radius
}

/// Angle gate in screen-Y-down degrees (`0°` = +X right, `90°` = +Y bottom).
/// Supports wraparound (`min_deg > max_deg`) across `0°/360°`.
pub fn within_angle_arc(
    center_x: i32,
    center_y: i32,
    sample: TouchSample,
    min_deg: f64,
    max_deg: f64,
) -> bool {
    let theta_deg = normalize_degrees(
        ((sample.y - center_y) as f64)
            .atan2((sample.x - center_x) as f64)
            .to_degrees(),
    );
    if min_deg <= max_deg {
        theta_deg >= min_deg && theta_deg <= max_deg
    } else {
        theta_deg >= min_deg || theta_deg <= max_deg
    }
}

pub fn within_horizontal_arc(
    center_x: i32,
    center_y: i32,
    sample: TouchSample,
    horizontal_start: i32,
    horizontal_end: i32,
) -> bool {
    let dx = (sample.x - center_x) as f64;
    let dy = (sample.y - center_y) as f64;
    let mut theta = dy.atan2(dx);
    if theta < 0.0 {
        theta += PI2;
    }
    let start = horizontal_start as f64 * ZONE_RADIANS;
    let end = horizontal_end as f64 * ZONE_RADIANS;
    if start <= end {
        theta >= start && theta <= end
    } else {
        theta >= start || theta <= end
    }
}

pub fn normalize_degrees(degrees: f64) -> f64 {
    let mut value = degrees % 360.0;
    if value < 0.0 {
        value += 360.0;
    }
    value
}

pub fn quadrant(theta_rad: f64) -> Quadrant {
    let degrees = normalize_degrees(theta_rad.to_degrees());
    if (45.0..135.0).contains(&degrees) {
        Quadrant::S
    } else if (135.0..225.0).contains(&degrees) {
        Quadrant::W
    } else if (225.0..315.0).contains(&degrees) {
        Quadrant::N
    } else {
        Quadrant::E
    }
}

fn polar_angle(config: &FsmConfig, sample: TouchSample) -> f64 {
    ((sample.y - config.center_y) as f64)
        .atan2((sample.x - config.center_x) as f64)
}

fn radius_mm(config: &FsmConfig, sample: TouchSample) -> f64 {
    let dx = (sample.x - config.center_x) as f64;
    let dy = (sample.y - config.center_y) as f64;
    dx.hypot(dy) / config.resolution_per_mm
}

fn scroll_wheel(hi_res: i32, config: &FsmConfig, sample: TouchSample) -> WheelDelta {
    if config.horizontal_enable
        && within_horizontal_arc(
            config.center_x,
            config.center_y,
            sample,
            config.horizontal_start,
            config.horizontal_end,
        )
    {
        WheelDelta {
            horizontal_hi_res: if config.reverse_horizontal {
                -hi_res
            } else {
                hi_res
            },
            vertical_hi_res: 0,
        }
    } else {
        WheelDelta {
            vertical_hi_res: if config.reverse_vertical {
                -hi_res
            } else {
                hi_res
            },
            horizontal_hi_res: 0,
        }
    }
}
