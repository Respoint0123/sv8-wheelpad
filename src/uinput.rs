//! Virtual devices created through `/dev/uinput`.
//!
//! The touchpad mirror exposes exactly the MT-B surface libinput needs for
//! one- and two-finger gestures.  It never advertises three-finger tools or
//! more than two MT slots, so a filter bug cannot leak a third finger into
//! userspace.

use std::path::Path;

use evdev::uinput::{VirtualDevice, VirtualDeviceBuilder};
use evdev::{
    AbsInfo, AbsoluteAxisType, AttributeSet, BusType, Device, EventType, InputEvent, InputId, Key,
    PropType, RelativeAxisType, UinputAbsSetup,
};
use tracing::warn;

use crate::error::{Error, Result};
use crate::filter::{Buttons, VirtualTouch};
use crate::fsm::HI_RES_STEP;

const VENDOR_ID: u16 = 0x6c6e; // "ln"
const WHEEL_PRODUCT_ID: u16 = 0x7770;
const TOUCHPAD_PRODUCT_ID: u16 = 0x7470;
const VERSION: u16 = 1;
const VIRTUAL_SLOTS: usize = 2;

const MIRRORED_AXES: [AbsoluteAxisType; 10] = [
    AbsoluteAxisType::ABS_X,
    AbsoluteAxisType::ABS_Y,
    AbsoluteAxisType::ABS_PRESSURE,
    AbsoluteAxisType::ABS_MT_SLOT,
    AbsoluteAxisType::ABS_MT_POSITION_X,
    AbsoluteAxisType::ABS_MT_POSITION_Y,
    AbsoluteAxisType::ABS_MT_TRACKING_ID,
    AbsoluteAxisType::ABS_MT_PRESSURE,
    AbsoluteAxisType::ABS_MT_TOUCH_MAJOR,
    AbsoluteAxisType::ABS_MT_TOUCH_MINOR,
];

pub struct UinputWheel {
    device: VirtualDevice,
    v_rem: i32,
    h_rem: i32,
}

impl UinputWheel {
    pub fn create() -> Result<Self> {
        if !Path::new("/dev/uinput").exists() {
            return Err(Error::UinputMissing);
        }
        let mut axes = AttributeSet::<RelativeAxisType>::new();
        axes.insert(RelativeAxisType::REL_WHEEL);
        axes.insert(RelativeAxisType::REL_WHEEL_HI_RES);
        axes.insert(RelativeAxisType::REL_HWHEEL);
        axes.insert(RelativeAxisType::REL_HWHEEL_HI_RES);

        let device = VirtualDeviceBuilder::new()
            .map_err(|source| Error::UinputCreate { source })?
            .name("SV8 WheelPad (virtual wheel)")
            .input_id(InputId::new(
                BusType::BUS_VIRTUAL,
                VENDOR_ID,
                WHEEL_PRODUCT_ID,
                VERSION,
            ))
            .with_relative_axes(&axes)
            .map_err(|source| Error::UinputCreate { source })?
            .build()
            .map_err(|source| Error::UinputCreate { source })?;

        Ok(Self {
            device,
            v_rem: 0,
            h_rem: 0,
        })
    }

    pub fn reset_remainders(&mut self) {
        self.v_rem = 0;
        self.h_rem = 0;
    }

    pub fn emit_v(&mut self, hi_res: i32) -> Result<()> {
        let mut rem = self.v_rem;
        let result = Self::emit_axis(
            &mut self.device,
            &mut rem,
            hi_res,
            RelativeAxisType::REL_WHEEL,
            RelativeAxisType::REL_WHEEL_HI_RES,
        );
        self.v_rem = rem;
        result
    }

    pub fn emit_h(&mut self, hi_res: i32) -> Result<()> {
        let mut rem = self.h_rem;
        let result = Self::emit_axis(
            &mut self.device,
            &mut rem,
            hi_res,
            RelativeAxisType::REL_HWHEEL,
            RelativeAxisType::REL_HWHEEL_HI_RES,
        );
        self.h_rem = rem;
        result
    }

    fn emit_axis(
        device: &mut VirtualDevice,
        rem: &mut i32,
        hi_res: i32,
        axis: RelativeAxisType,
        hi_res_axis: RelativeAxisType,
    ) -> Result<()> {
        if hi_res == 0 {
            return Ok(());
        }
        *rem = rem.saturating_add(hi_res);
        let notches = *rem / HI_RES_STEP;
        *rem -= notches * HI_RES_STEP;

        let events = [
            InputEvent::new(EventType::RELATIVE, hi_res_axis.0, hi_res),
            InputEvent::new(EventType::RELATIVE, axis.0, notches),
        ];
        let slice = if notches != 0 {
            &events[..]
        } else {
            &events[..1]
        };
        device
            .emit(slice)
            .map_err(|source| Error::UinputWrite { source })
    }
}

#[derive(Clone, Copy, Debug)]
struct VirtualSlot {
    physical_tracking_id: i32,
    virtual_tracking_id: i32,
}

pub struct UinputTouchpad {
    device: VirtualDevice,
    active: [Option<VirtualSlot>; VIRTUAL_SLOTS],
    next_tracking_id: i32,
    buttons: Buttons,
    left: bool,
    right: bool,
}

impl UinputTouchpad {
    pub fn create_from_physical(physical: &Device) -> Result<Self> {
        if !Path::new("/dev/uinput").exists() {
            return Err(Error::UinputMissing);
        }

        let name = format!(
            "{} (sv8-wheelpad)",
            physical.name().unwrap_or("Synaptics TM3136-020")
        );
        let abs_state = physical
            .get_abs_state()
            .map_err(|source| Error::EvdevRead { source })?;

        let mut keys = AttributeSet::<Key>::new();
        for key in [
            Key::BTN_LEFT,
            Key::BTN_RIGHT,
            Key::BTN_TOUCH,
            Key::BTN_TOOL_FINGER,
            Key::BTN_TOOL_DOUBLETAP,
        ] {
            keys.insert(key);
        }

        let mut properties = AttributeSet::<PropType>::new();
        for property in physical.properties().iter() {
            if property == PropType::SEMI_MT {
                warn!("filtering INPUT_PROP_SEMI_MT from the virtual touchpad");
                continue;
            }
            properties.insert(property);
        }
        properties.insert(PropType::POINTER);

        let mut builder = VirtualDeviceBuilder::new()
            .map_err(|source| Error::UinputCreate { source })?
            .name(&name)
            .input_id(InputId::new(
                BusType::BUS_VIRTUAL,
                VENDOR_ID,
                TOUCHPAD_PRODUCT_ID,
                VERSION,
            ))
            .with_keys(&keys)
            .map_err(|source| Error::UinputCreate { source })?
            .with_properties(&properties)
            .map_err(|source| Error::UinputCreate { source })?;

        for axis in MIRRORED_AXES {
            let raw = abs_state[axis.0 as usize];
            let info = if axis == AbsoluteAxisType::ABS_MT_SLOT {
                AbsInfo::new(0, 0, 1, 0, 0, raw.resolution)
            } else {
                AbsInfo::new(
                    raw.value,
                    raw.minimum,
                    raw.maximum,
                    raw.fuzz,
                    raw.flat,
                    raw.resolution,
                )
            };
            builder = builder
                .with_absolute_axis(&UinputAbsSetup::new(axis, info))
                .map_err(|source| Error::UinputCreate { source })?;
        }

        let device = builder
            .build()
            .map_err(|source| Error::UinputCreate { source })?;

        Ok(Self {
            device,
            active: [None; VIRTUAL_SLOTS],
            next_tracking_id: 1,
            buttons: Buttons::default(),
            left: false,
            right: false,
        })
    }

    /// Emit a complete clean touch frame.  `touches` must use virtual slots
    /// 0..=1; extra or duplicate slots are ignored defensively.
    pub fn emit_touch(&mut self, touches: &[VirtualTouch], buttons: Buttons) -> Result<()> {
        let mut incoming: [Option<VirtualTouch>; VIRTUAL_SLOTS] = [None; VIRTUAL_SLOTS];
        for touch in touches {
            let index = touch.slot as usize;
            if index < VIRTUAL_SLOTS && incoming[index].is_none() {
                incoming[index] = Some(*touch);
            }
        }

        let mut events = Vec::with_capacity(64);

        // End every slot that disappears or changes physical identity before
        // starting replacements.  This is the only ordering libinput accepts
        // without inventing a movement between unrelated contacts.
        for (slot, state) in self.active.iter_mut().enumerate() {
            let replace = match (state.as_ref(), incoming[slot]) {
                (Some(_), None) => true,
                (Some(previous), Some(touch)) => {
                    previous.physical_tracking_id != touch.tracking_id
                        || touch.bump_tracking_id
                }
                (None, _) => false,
            };
            if replace {
                events.push(InputEvent::new(
                    EventType::ABSOLUTE,
                    AbsoluteAxisType::ABS_MT_SLOT.0,
                    slot as i32,
                ));
                events.push(InputEvent::new(
                    EventType::ABSOLUTE,
                    AbsoluteAxisType::ABS_MT_TRACKING_ID.0,
                    -1,
                ));
                *state = None;
            }
        }

        for (slot, touch) in incoming.iter().enumerate() {
            let Some(touch) = touch else {
                continue;
            };
            let needs_new_id = self.active[slot].is_none();
            let virtual_tracking_id = if needs_new_id {
                let id = self.allocate_tracking_id();
                self.active[slot] = Some(VirtualSlot {
                    physical_tracking_id: touch.tracking_id,
                    virtual_tracking_id: id,
                });
                id
            } else {
                self.active[slot]
                    .expect("slot was checked above")
                    .virtual_tracking_id
            };

            events.push(InputEvent::new(
                EventType::ABSOLUTE,
                AbsoluteAxisType::ABS_MT_SLOT.0,
                slot as i32,
            ));
            events.push(InputEvent::new(
                EventType::ABSOLUTE,
                AbsoluteAxisType::ABS_MT_TRACKING_ID.0,
                virtual_tracking_id,
            ));
            events.push(InputEvent::new(
                EventType::ABSOLUTE,
                AbsoluteAxisType::ABS_MT_POSITION_X.0,
                touch.x,
            ));
            events.push(InputEvent::new(
                EventType::ABSOLUTE,
                AbsoluteAxisType::ABS_MT_POSITION_Y.0,
                touch.y,
            ));
            events.push(InputEvent::new(
                EventType::ABSOLUTE,
                AbsoluteAxisType::ABS_MT_PRESSURE.0,
                touch.pressure,
            ));
            events.push(InputEvent::new(
                EventType::ABSOLUTE,
                AbsoluteAxisType::ABS_MT_TOUCH_MAJOR.0,
                touch.major,
            ));
            events.push(InputEvent::new(
                EventType::ABSOLUTE,
                AbsoluteAxisType::ABS_MT_TOUCH_MINOR.0,
                touch.minor,
            ));
        }

        let count = incoming.iter().filter(|touch| touch.is_some()).count();
        if let Some(primary) = incoming.iter().flatten().next() {
            events.push(InputEvent::new(
                EventType::ABSOLUTE,
                AbsoluteAxisType::ABS_X.0,
                primary.x,
            ));
            events.push(InputEvent::new(
                EventType::ABSOLUTE,
                AbsoluteAxisType::ABS_Y.0,
                primary.y,
            ));
            events.push(InputEvent::new(
                EventType::ABSOLUTE,
                AbsoluteAxisType::ABS_PRESSURE.0,
                primary.pressure,
            ));
        }

        events.push(InputEvent::new(
            EventType::KEY,
            Key::BTN_TOUCH.code(),
            i32::from(count > 0),
        ));
        events.push(InputEvent::new(
            EventType::KEY,
            Key::BTN_TOOL_FINGER.code(),
            i32::from(count == 1),
        ));
        events.push(InputEvent::new(
            EventType::KEY,
            Key::BTN_TOOL_DOUBLETAP.code(),
            i32::from(count == 2),
        ));
        self.append_button_changes(&mut events, buttons);

        self.buttons = buttons;
        self.left = buttons.left;
        self.right = buttons.right;
        self.device
            .emit(&events)
            .map_err(|source| Error::UinputWrite { source })
    }

    /// Lift all virtual contacts immediately.  Used the instant the FSM enters
    /// Scrolling or Dialing, before any further physical motion is consumed:
    /// libinput must never see a frozen touch teleport across the pad.
    pub fn synthetic_lift(&mut self, buttons: Buttons) -> Result<()> {
        let mut events = Vec::with_capacity(16);
        for (slot, state) in self.active.iter_mut().enumerate() {
            if state.take().is_some() {
                events.push(InputEvent::new(
                    EventType::ABSOLUTE,
                    AbsoluteAxisType::ABS_MT_SLOT.0,
                    slot as i32,
                ));
                events.push(InputEvent::new(
                    EventType::ABSOLUTE,
                    AbsoluteAxisType::ABS_MT_TRACKING_ID.0,
                    -1,
                ));
            }
        }
        events.push(InputEvent::new(
            EventType::KEY,
            Key::BTN_TOUCH.code(),
            0,
        ));
        events.push(InputEvent::new(
            EventType::KEY,
            Key::BTN_TOOL_FINGER.code(),
            0,
        ));
        events.push(InputEvent::new(
            EventType::KEY,
            Key::BTN_TOOL_DOUBLETAP.code(),
            0,
        ));
        self.append_button_changes(&mut events, buttons);
        self.buttons = buttons;
        self.left = buttons.left;
        self.right = buttons.right;
        self.device
            .emit(&events)
            .map_err(|source| Error::UinputWrite { source })
    }

    /// Forward physical click state without touching MT state.  Called while
    /// touch motion is suppressed, so a click during a circle is never lost.
    pub fn emit_buttons(&mut self, buttons: Buttons) -> Result<()> {
        if buttons.left == self.left && buttons.right == self.right {
            return Ok(());
        }
        let mut events = Vec::with_capacity(4);
        self.append_button_changes(&mut events, buttons);
        self.buttons = buttons;
        self.left = buttons.left;
        self.right = buttons.right;
        self.device
            .emit(&events)
            .map_err(|source| Error::UinputWrite { source })
    }

    fn append_button_changes(&mut self, events: &mut Vec<InputEvent>, buttons: Buttons) {
        if self.left != buttons.left {
            events.push(InputEvent::new(
                EventType::KEY,
                Key::BTN_LEFT.code(),
                i32::from(buttons.left),
            ));
        }
        if self.right != buttons.right {
            events.push(InputEvent::new(
                EventType::KEY,
                Key::BTN_RIGHT.code(),
                i32::from(buttons.right),
            ));
        }
    }

    fn allocate_tracking_id(&mut self) -> i32 {
        let id = self.next_tracking_id;
        self.next_tracking_id = if id == i32::MAX { 1 } else { id + 1 };
        id
    }
}
