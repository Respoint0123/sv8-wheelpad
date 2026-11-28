use evdev::{AbsoluteAxisType, EventType, InputEvent, Key};

use sv8_wheelpad::filter::{Buttons, VirtualTouch};
use sv8_wheelpad::uinput::TouchEventPlanner;

fn touch(slot: u8, tracking_id: i32, x: i32, y: i32, bump_tracking_id: bool) -> VirtualTouch {
    VirtualTouch {
        slot,
        physical_slot: slot,
        tracking_id,
        x,
        y,
        pressure: 50,
        major: 4,
        minor: 3,
        bump_tracking_id,
    }
}

fn slot_tracking_ids(batch: &[InputEvent], target_slot: i32) -> Vec<i32> {
    let mut current_slot = 0;
    let mut ids = Vec::new();
    for event in batch {
        if event.event_type() == EventType::ABSOLUTE {
            if event.code() == AbsoluteAxisType::ABS_MT_SLOT.0 {
                current_slot = event.value();
            } else if event.code() == AbsoluteAxisType::ABS_MT_TRACKING_ID.0
                && current_slot == target_slot
            {
                ids.push(event.value());
            }
        }
    }
    ids
}

fn key_value(batch: &[InputEvent], key: Key) -> Option<i32> {
    batch
        .iter()
        .find(|event| event.event_type() == EventType::KEY && event.code() == key.code())
        .map(InputEvent::value)
}

fn assert_no_same_frame_end_and_begin(batches: &[Vec<InputEvent>]) {
    for batch in batches {
        for slot in [0, 1] {
            let ids = slot_tracking_ids(batch, slot);
            let ended = ids.iter().any(|&id| id < 0);
            let began = ids.iter().any(|&id| id >= 0);
            assert!(
                !(ended && began),
                "slot {slot} ended and began in the same SYN batch: {ids:?}"
            );
        }
    }
}

#[test]
fn bump_tracking_id_splits_end_and_begin_across_two_batches() {
    let mut planner = TouchEventPlanner::new();
    let buttons = Buttons {
        touch: true,
        left: false,
        right: false,
    };

    let init = planner.plan_touch(&[touch(0, 10, 200, 200, false)], buttons);
    assert_eq!(init.len(), 1);
    let initial_ids = slot_tracking_ids(&init[0], 0);
    assert_eq!(initial_ids.len(), 1);
    assert!(initial_ids[0] > 0);

    // Simulates rigid-pair 2->1 lift where surviving slot 0 requests bump_tracking_id.
    let split = planner.plan_touch(&[touch(0, 10, 420, 420, true)], buttons);
    assert_eq!(split.len(), 2);
    assert_no_same_frame_end_and_begin(&split);

    assert_eq!(slot_tracking_ids(&split[0], 0), vec![-1]);
    assert_eq!(key_value(&split[0], Key::BTN_TOUCH), Some(0));
    assert_eq!(key_value(&split[0], Key::BTN_TOOL_FINGER), Some(0));

    let restarted = slot_tracking_ids(&split[1], 0);
    assert_eq!(restarted.len(), 1);
    assert!(restarted[0] > initial_ids[0]);
    assert_eq!(key_value(&split[1], Key::BTN_TOUCH), Some(1));
    assert_eq!(key_value(&split[1], Key::BTN_TOOL_FINGER), Some(1));
}

#[test]
fn physical_id_replacement_on_one_slot_keeps_other_slot_touching_in_first_batch() {
    let mut planner = TouchEventPlanner::new();
    let buttons = Buttons::default();

    let two = planner.plan_touch(
        &[touch(0, 1, 100, 100, false), touch(1, 2, 300, 300, false)],
        buttons,
    );
    assert_eq!(two.len(), 1);

    // Replace slot 0 physical tracking id while slot 1 remains down.
    let replaced = planner.plan_touch(
        &[touch(0, 3, 120, 120, false), touch(1, 2, 310, 310, false)],
        buttons,
    );
    assert_eq!(replaced.len(), 2);
    assert_no_same_frame_end_and_begin(&replaced);

    // Batch 0 ends slot 0 only, so slot 1 keeps BTN_TOUCH=1 / BTN_TOOL_FINGER=1.
    assert_eq!(slot_tracking_ids(&replaced[0], 0), vec![-1]);
    assert!(slot_tracking_ids(&replaced[0], 1).is_empty());
    assert_eq!(key_value(&replaced[0], Key::BTN_TOUCH), Some(1));
    assert_eq!(key_value(&replaced[0], Key::BTN_TOOL_FINGER), Some(1));
    assert_eq!(key_value(&replaced[0], Key::BTN_TOOL_DOUBLETAP), Some(0));

    // Batch 1 starts new slot 0 id and restores doubletap.
    assert!(slot_tracking_ids(&replaced[1], 0)[0] > 0);
    assert_eq!(key_value(&replaced[1], Key::BTN_TOUCH), Some(1));
    assert_eq!(key_value(&replaced[1], Key::BTN_TOOL_DOUBLETAP), Some(1));
}

#[test]
fn normal_move_emits_single_batch_and_synthetic_lift_preserves_buttons() {
    let mut planner = TouchEventPlanner::new();
    let touch_down = Buttons {
        touch: true,
        left: false,
        right: false,
    };
    let _ = planner.plan_touch(&[touch(0, 5, 500, 500, false)], touch_down);
    let moved = planner.plan_touch(&[touch(0, 5, 520, 510, false)], touch_down);
    assert_eq!(moved.len(), 1);

    let click = Buttons {
        touch: true,
        left: true,
        right: false,
    };
    let lift = planner.plan_synthetic_lift(click);
    assert_eq!(slot_tracking_ids(&lift, 0), vec![-1]);
    assert_eq!(key_value(&lift, Key::BTN_TOUCH), Some(0));
    assert_eq!(key_value(&lift, Key::BTN_LEFT), Some(1));
}
