use sv8_wheelpad::filter::{
    FilterSettings, FilteredFrame, PhysicalFrame, Slot, TouchFilter, TouchSample,
};

fn settings() -> FilterSettings {
    FilterSettings {
        palm_pressure: 120,
        palm_major: 12,
        boundary_guard: false,
        disable_pinch: true,
        max_fingers: 2,
    }
}

fn slot(tracking_id: i32, x: i32, y: i32, pressure: i32, major: i32) -> Slot {
    Slot {
        tracking_id,
        x,
        y,
        pressure,
        major,
        minor: 4,
    }
}

fn frame(ts_ms: u64, slots: &[Slot]) -> PhysicalFrame {
    let mut frame = PhysicalFrame {
        ts_ms,
        ..PhysicalFrame::default()
    };
    for (index, touch) in slots.iter().enumerate() {
        frame.slots[index] = *touch;
    }
    frame
}

fn touch_at(frame: &FilteredFrame, slot: u8) -> (i32, i32) {
    let touch = frame
        .touches
        .iter()
        .find(|touch| touch.slot == slot)
        .expect("virtual slot present");
    (touch.x, touch.y)
}

fn pair_distance_sq(frame: &FilteredFrame) -> i64 {
    let first = &frame.touches[0];
    let second = &frame.touches[1];
    let dx = (second.x - first.x) as i64;
    let dy = (second.y - first.y) as i64;
    dx * dx + dy * dy
}

#[test]
fn palm_latch_rejects_contact_until_physical_lift() {
    let mut filter = TouchFilter::new(settings(), 0, 1000, 0, 1000);

    let palm = filter.process(&frame(1, &[slot(1, 500, 500, 150, 5)]));
    assert!(!palm.contact);
    assert!(palm.touches.is_empty());

    // The same tracking id is still latched even after pressure drops.
    let still_palm = filter.process(&frame(2, &[slot(1, 500, 500, 20, 5)]));
    assert!(!still_palm.contact);
    assert!(still_palm.touches.is_empty());

    // Lifting releases the latch; a later contact with the same id is fresh.
    let lifted = filter.process(&frame(3, &[]));
    assert!(!lifted.contact);

    let accepted = filter.process(&frame(4, &[slot(1, 500, 500, 20, 5)]));
    assert!(accepted.contact);
    assert_eq!(accepted.finger_count, 1);

    // A contact first seen as a finger can be latched as a palm when its
    // capacitive major axis grows.
    let mut filter = TouchFilter::new(settings(), 0, 1000, 0, 1000);
    let finger = filter.process(&frame(10, &[slot(7, 500, 500, 20, 5)]));
    assert_eq!(finger.finger_count, 1);

    let became_palm = filter.process(&frame(11, &[slot(7, 500, 500, 20, 20)]));
    assert!(became_palm.touches.is_empty());

    let still_latched = filter.process(&frame(12, &[slot(7, 500, 500, 20, 5)]));
    assert!(still_latched.touches.is_empty());
}

#[test]
fn boundary_start_guard_suppresses_first_sample_then_rebaselines() {
    let settings = FilterSettings {
        palm_pressure: 0,
        palm_major: 0,
        boundary_guard: true,
        disable_pinch: true,
        max_fingers: 2,
    };
    let mut filter = TouchFilter::new(settings, 0, 100, 0, 100);

    let boundary = filter.process(&frame(1, &[slot(1, 0, 50, 10, 5)]));
    assert!(!boundary.contact);
    assert!(boundary.touches.is_empty());

    // The id is no longer fresh, so the next report re-baselines the gesture.
    let rebaselined = filter.process(&frame(2, &[slot(1, 4, 50, 10, 5)]));
    assert!(rebaselined.contact);
    assert_eq!(rebaselined.primary, Some(TouchSample { x: 4, y: 50 }));
    assert_eq!(rebaselined.finger_count, 1);

    // A different fresh contact on the boundary is suppressed independently.
    let mixed = filter.process(&frame(
        3,
        &[slot(1, 5, 50, 10, 5), slot(2, 100, 100, 10, 5)],
    ));
    assert_eq!(mixed.finger_count, 1);
    assert_eq!(mixed.primary, Some(TouchSample { x: 5, y: 50 }));
}

#[test]
fn max_finger_cap_drops_third_finger() {
    let settings = FilterSettings {
        disable_pinch: false,
        ..settings()
    };
    let mut filter = TouchFilter::new(settings, 0, 1000, 0, 1000);

    let output = filter.process(&frame(
        1,
        &[
            slot(1, 300, 500, 10, 5),
            slot(2, 400, 500, 10, 5),
            slot(3, 500, 500, 10, 5),
        ],
    ));

    assert_eq!(output.active_physical, 3);
    assert_eq!(output.finger_count, 2);
    assert_eq!(output.touches.len(), 2);
    assert_eq!(output.touches[0].tracking_id, 1);
    assert_eq!(output.touches[1].tracking_id, 2);
    assert!(output.touches.iter().all(|touch| touch.tracking_id != 3));
    assert_eq!(output.primary, Some(TouchSample { x: 300, y: 500 }));
}

#[test]
fn rigid_pair_preserves_distance_and_bumps_id_when_one_finger_lifts() {
    let mut filter = TouchFilter::new(settings(), 0, 1000, 0, 1000);

    let initial = filter.process(&frame(
        1,
        &[slot(1, 400, 500, 10, 5), slot(2, 600, 500, 10, 5)],
    ));
    assert_eq!(initial.finger_count, 2);
    assert_eq!(touch_at(&initial, 0), (400, 500));
    assert_eq!(touch_at(&initial, 1), (600, 500));
    let locked_distance_sq = pair_distance_sq(&initial);

    // Fingers diverge to twice their separation; the lock keeps the pair rigid.
    let diverged = filter.process(&frame(
        2,
        &[slot(1, 300, 500, 10, 5), slot(2, 700, 500, 10, 5)],
    ));
    assert_eq!(touch_at(&diverged, 0), (400, 500));
    assert_eq!(touch_at(&diverged, 1), (600, 500));
    assert_eq!(pair_distance_sq(&diverged), locked_distance_sq);

    // The centroid can translate rigidly.
    let translated = filter.process(&frame(
        3,
        &[slot(1, 500, 500, 10, 5), slot(2, 900, 500, 10, 5)],
    ));
    assert_eq!(touch_at(&translated, 0), (600, 500));
    assert_eq!(touch_at(&translated, 1), (800, 500));
    assert_eq!(pair_distance_sq(&translated), locked_distance_sq);

    // Clamping at the pad edge preserves the inter-finger distance.
    let clamped = filter.process(&frame(
        4,
        &[slot(1, 900, 500, 10, 5), slot(2, 1300, 500, 10, 5)],
    ));
    assert_eq!(touch_at(&clamped, 0), (800, 500));
    assert_eq!(touch_at(&clamped, 1), (1000, 500));
    assert_eq!(pair_distance_sq(&clamped), locked_distance_sq);

    // Dropping from two fingers to one requires a fresh virtual tracking id.
    let single = filter.process(&frame(5, &[slot(1, 850, 500, 10, 5)]));
    assert_eq!(single.finger_count, 1);
    assert_eq!(single.touches[0].tracking_id, 1);
    assert!(single.touches[0].bump_tracking_id);

    let following = filter.process(&frame(6, &[slot(1, 860, 500, 10, 5)]));
    assert_eq!(following.finger_count, 1);
    assert!(!following.touches[0].bump_tracking_id);
}
