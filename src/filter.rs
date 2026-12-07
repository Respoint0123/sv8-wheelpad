//! Pure touch-frame policy: palm rejection, start-jump suppression, finger
//! capping and the rigid two-finger pair lock.
//!
//! The filter is deliberately unaware of evdev, uinput and the wall clock.
//! It consumes a fully assembled [`PhysicalFrame`] and returns a
//! [`FilteredFrame`] that the runtime can forward without further policy.

use std::collections::BTreeSet;

use crate::config;

pub const MAX_MT_SLOTS: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TouchSample {
    pub x: i32,
    pub y: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Buttons {
    pub touch: bool,
    pub left: bool,
    pub right: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Slot {
    pub tracking_id: i32,
    pub x: i32,
    pub y: i32,
    pub pressure: i32,
    pub major: i32,
    pub minor: i32,
}

impl Default for Slot {
    fn default() -> Self {
        Self {
            tracking_id: -1,
            x: 0,
            y: 0,
            pressure: 0,
            major: 0,
            minor: 0,
        }
    }
}

impl Slot {
    pub fn is_active(&self) -> bool {
        self.tracking_id >= 0
    }
}

/// One SYN_REPORT-bounded snapshot of the physical device.
#[derive(Clone, Debug, Default)]
pub struct PhysicalFrame {
    pub ts_ms: u64,
    pub slots: [Slot; MAX_MT_SLOTS],
    pub buttons: Buttons,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FilterSettings {
    pub palm_pressure: i32,
    pub palm_major: i32,
    pub boundary_guard: bool,
    pub disable_pinch: bool,
    pub max_fingers: u8,
}

impl From<&config::FilterConfig> for FilterSettings {
    fn from(value: &config::FilterConfig) -> Self {
        Self {
            palm_pressure: value.palm_pressure,
            palm_major: value.palm_major,
            boundary_guard: value.boundary_guard,
            disable_pinch: value.disable_pinch,
            max_fingers: value.max_fingers,
        }
    }
}

/// A touch the runtime may forward. `slot` is always a virtual slot in
/// `0..=1`; physical slot numbering is preserved separately for diagnostics.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VirtualTouch {
    pub slot: u8,
    pub physical_slot: u8,
    pub tracking_id: i32,
    pub x: i32,
    pub y: i32,
    pub pressure: i32,
    pub major: i32,
    pub minor: i32,
    /// The runtime must allocate a fresh virtual tracking id for this touch.
    pub bump_tracking_id: bool,
}

#[derive(Clone, Debug)]
pub struct FilteredFrame {
    pub ts_ms: u64,
    pub contact: bool,
    pub finger_count: u8,
    pub primary: Option<TouchSample>,
    pub touches: Vec<VirtualTouch>,
    pub buttons: Buttons,
    /// Number of active, non-palm physical slots before the configured cap.
    pub active_physical: u8,
}

impl FilteredFrame {
    pub fn empty(ts_ms: u64) -> Self {
        Self {
            ts_ms,
            contact: false,
            finger_count: 0,
            primary: None,
            touches: Vec::new(),
            buttons: Buttons::default(),
            active_physical: 0,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct PairLock {
    ids: [i32; 2],
    dx: f64,
    dy: f64,
}

pub struct TouchFilter {
    settings: FilterSettings,
    min_x: i32,
    max_x: i32,
    min_y: i32,
    max_y: i32,
    /// Tracking ids that were active on the previous frame.  A tracking id
    /// absent here is a fresh contact and is subject to the boundary guard.
    seen: BTreeSet<i32>,
    /// Latched until the physical tracking id lifts.
    palms: BTreeSet<i32>,
    pair: Option<PairLock>,
}

impl TouchFilter {
    pub fn new(settings: FilterSettings, min_x: i32, max_x: i32, min_y: i32, max_y: i32) -> Self {
        Self {
            settings,
            min_x,
            max_x,
            min_y,
            max_y,
            seen: BTreeSet::new(),
            palms: BTreeSet::new(),
            pair: None,
        }
    }

    pub fn settings(&self) -> FilterSettings {
        self.settings
    }

    pub fn process(&mut self, raw: &PhysicalFrame) -> FilteredFrame {
        let mut current_ids = BTreeSet::new();
        let mut boundary_ids = BTreeSet::new();

        for slot in raw.slots.iter().filter(|slot| slot.is_active()) {
            let tid = slot.tracking_id;
            current_ids.insert(tid);

            if !self.seen.contains(&tid) {
                let is_palm = self.is_palm(slot);
                if is_palm {
                    self.palms.insert(tid);
                } else if self.settings.boundary_guard && self.at_boundary(slot) {
                    // Suppress the first sample.  On the next report the id
                    // is no longer "fresh", so the next position becomes the
                    // re-baselined start of the gesture.
                    boundary_ids.insert(tid);
                }
            } else if self.is_palm(slot) {
                // A finger can be recognised as a palm after it has moved.
                self.palms.insert(tid);
            }
        }

        // Latch lifetime is exactly the physical contact lifetime.
        self.palms.retain(|tid| current_ids.contains(tid));
        self.seen = current_ids;

        let mut candidates: Vec<(u8, Slot)> = raw
            .slots
            .iter()
            .copied()
            .enumerate()
            .filter(|(_, slot)| {
                slot.is_active()
                    && !self.palms.contains(&slot.tracking_id)
                    && !boundary_ids.contains(&slot.tracking_id)
            })
            .map(|(index, slot)| (index as u8, slot))
            .collect();
        candidates.sort_by_key(|(index, _)| *index);

        let active_physical = candidates.len() as u8;
        candidates.truncate(self.settings.max_fingers.clamp(1, 2) as usize);

        let had_pair = self.pair;
        let mut bump = false;
        let mut output = Vec::with_capacity(candidates.len());

        if self.settings.disable_pinch && candidates.len() == 2 {
            let ids = [candidates[0].1.tracking_id, candidates[1].1.tracking_id];
            let lock = match self.pair {
                Some(pair) if pair.ids == ids => pair,
                _ => {
                    let dx = (candidates[1].1.x - candidates[0].1.x) as f64;
                    let dy = (candidates[1].1.y - candidates[0].1.y) as f64;
                    let dx = dx.clamp(
                        -((self.max_x - self.min_x).max(0) as f64),
                        (self.max_x - self.min_x).max(0) as f64,
                    );
                    let dy = dy.clamp(
                        -((self.max_y - self.min_y).max(0) as f64),
                        (self.max_y - self.min_y).max(0) as f64,
                    );
                    PairLock { ids, dx, dy }
                }
            };
            self.pair = Some(lock);

            let cx = (candidates[0].1.x as f64 + candidates[1].1.x as f64) / 2.0;
            let cy = (candidates[0].1.y as f64 + candidates[1].1.y as f64) / 2.0;
            let (x0, x1) = rigid_pair(cx, lock.dx, self.min_x, self.max_x);
            let (y0, y1) = rigid_pair(cy, lock.dy, self.min_y, self.max_y);

            output.push(virtual_touch(
                0,
                candidates[0].0,
                candidates[0].1,
                x0,
                y0,
                false,
            ));
            output.push(virtual_touch(
                1,
                candidates[1].0,
                candidates[1].1,
                x1,
                y1,
                false,
            ));
        } else {
            if had_pair.is_some() && candidates.len() == 1 && self.settings.disable_pinch {
                // The surviving finger may be at a different place than the
                // rigid-pair projection libinput last saw.  A fresh virtual id
                // makes that a new contact rather than a teleport.
                bump = true;
            }
            self.pair = None;
            for (virtual_slot, (physical_slot, slot)) in candidates.iter().copied().enumerate() {
                output.push(virtual_touch(
                    virtual_slot as u8,
                    physical_slot,
                    slot,
                    slot.x,
                    slot.y,
                    bump && virtual_slot == 0,
                ));
            }
        }

        let primary = output.first().map(|touch| TouchSample {
            x: touch.x,
            y: touch.y,
        });
        FilteredFrame {
            ts_ms: raw.ts_ms,
            contact: !output.is_empty(),
            finger_count: output.len() as u8,
            primary,
            touches: output,
            buttons: raw.buttons,
            active_physical,
        }
    }

    fn is_palm(&self, slot: &Slot) -> bool {
        (self.settings.palm_major > 0 && slot.major >= self.settings.palm_major)
            || (self.settings.palm_pressure > 0 && slot.pressure >= self.settings.palm_pressure)
    }

    fn at_boundary(&self, slot: &Slot) -> bool {
        slot.x == self.min_x || slot.x == self.max_x || slot.y == self.min_y || slot.y == self.max_y
    }
}

fn virtual_touch(
    slot: u8,
    physical_slot: u8,
    raw: Slot,
    x: i32,
    y: i32,
    bump_tracking_id: bool,
) -> VirtualTouch {
    VirtualTouch {
        slot,
        physical_slot,
        tracking_id: raw.tracking_id,
        x,
        y,
        pressure: raw.pressure,
        major: raw.major,
        minor: raw.minor,
        bump_tracking_id,
    }
}

/// Project a centroid plus a signed axis offset into `[min, max]` as a rigid
/// group.  Clamping the centroid rather than each endpoint is what preserves
/// the pair's distance and therefore prevents a pinch-induced scale.
fn rigid_pair(center: f64, offset: f64, min: i32, max: i32) -> (i32, i32) {
    let width = (max - min).max(0) as f64;
    let offset = offset.clamp(-width, width);
    let half = offset.abs() / 2.0;
    let center = center.clamp(min as f64 + half, max as f64 - half);
    let a = (center - offset / 2.0).round() as i32;
    let b = (center + offset / 2.0).round() as i32;
    (a.clamp(min, max), b.clamp(min, max))
}
