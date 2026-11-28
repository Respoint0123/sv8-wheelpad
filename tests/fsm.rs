use sv8_wheelpad::filter::{FilteredFrame, TouchSample};
use sv8_wheelpad::fsm::{
    radial_gate_ok, Fsm, FsmConfig, FsmState, GestureEventKind, GestureMode, ModeOverride,
    ModifierFlags, STATIONARY_EXIT_FRAMES,
};

fn config() -> FsmConfig {
    FsmConfig {
        center_x: 0,
        center_y: 0,
        outer_ring_units: 500.0,
        resolution_per_mm: 10.0,
        start_arc_enable: false,
        start_arc_min_deg: 45.0,
        start_arc_max_deg: 135.0,
        scroll_enable: true,
        reverse_vertical: false,
        horizontal_enable: false,
        reverse_horizontal: false,
        sensitivity: 0,
        horizontal_start: 2,
        horizontal_end: 6,
        dial_enable: true,
        dial_modifiers: vec!["super".to_string(), "alt".to_string()],
        detent_deg: 15.0,
        emit_wheel: false,
    }
}

fn frame(ts_ms: u64, sample: TouchSample) -> FilteredFrame {
    let mut frame = FilteredFrame::empty(ts_ms);
    frame.contact = true;
    frame.finger_count = 1;
    frame.primary = Some(sample);
    frame
}

fn two_finger_frame(ts_ms: u64, sample: TouchSample) -> FilteredFrame {
    let mut frame = frame(ts_ms, sample);
    frame.finger_count = 2;
    frame
}

fn point(degrees: f64, radius: f64) -> TouchSample {
    let radians = degrees.to_radians();
    TouchSample {
        x: (radius * radians.cos()).round() as i32,
        y: (radius * radians.sin()).round() as i32,
    }
}

fn start_scroll_gesture(fsm: &mut Fsm, config: &FsmConfig, mods: ModifierFlags) -> TouchSample {
    fsm.set_mode_override(ModeOverride::Scroll);
    let engage = point(0.0, 600.0);
    let trigger = point(12.0, 600.0);

    let armed = fsm.step(&frame(0, engage), config, mods);
    assert!(!armed.synthetic_lift);
    assert_eq!(
        fsm.state(),
        FsmState::Moving {
            engage_start: engage
        }
    );

    let begun = fsm.step(&frame(1, trigger), config, mods);
    assert!(begun.synthetic_lift);
    assert_eq!(fsm.state(), FsmState::Scrolling);
    assert!(begun
        .events
        .iter()
        .any(|event| event.event == GestureEventKind::Start && event.mode == GestureMode::Scroll));
    trigger
}

#[test]
fn effective_mode_selects_dial_only_with_matching_modifiers() {
    let config = config();
    let none = ModifierFlags::default();
    let dial_mods = ModifierFlags {
        super_key: true,
        alt: true,
        ..ModifierFlags::default()
    };

    assert_eq!(
        config.effective_mode(ModeOverride::Auto, none),
        ModeOverride::Scroll
    );
    assert_eq!(
        config.effective_mode(ModeOverride::Auto, dial_mods),
        ModeOverride::Dial
    );
    assert_eq!(
        config.effective_mode(ModeOverride::Scroll, dial_mods),
        ModeOverride::Scroll
    );
    assert_eq!(
        config.effective_mode(ModeOverride::Dial, none),
        ModeOverride::Dial
    );
    assert_eq!(
        config.effective_mode(ModeOverride::Pointer, dial_mods),
        ModeOverride::Pointer
    );

    let mut disabled = config;
    disabled.dial_enable = false;
    assert_eq!(
        disabled.effective_mode(ModeOverride::Auto, dial_mods),
        ModeOverride::Scroll
    );
}

#[test]
fn scroll_and_dial_modes_transition_and_enter_with_synthetic_lift() {
    let config = config();
    let mods = ModifierFlags::default();
    let engage = point(0.0, 600.0);
    let trigger = point(12.0, 600.0);
    let mut fsm = Fsm::new();
    fsm.set_mode_override(ModeOverride::Scroll);

    let armed = fsm.step(&frame(0, engage), &config, mods);
    assert!(!armed.synthetic_lift);

    let scroll_start = fsm.step(&frame(1, trigger), &config, mods);
    assert!(scroll_start.synthetic_lift);
    assert_eq!(fsm.state(), FsmState::Scrolling);
    assert!(scroll_start.events.iter().any(|event| {
        event.event == GestureEventKind::Start && event.mode == GestureMode::Scroll
    }));

    // Changing the override mid-gesture terminates scroll and traps in Contact until lift ...
    fsm.set_mode_override(ModeOverride::Dial);
    let switched = fsm.step(&frame(2, trigger), &config, mods);
    assert_eq!(fsm.state(), FsmState::Contact);
    assert!(!switched.synthetic_lift);
    assert!(switched
        .events
        .iter()
        .any(|event| event.event == GestureEventKind::End && event.mode == GestureMode::Scroll));

    // ... lifting resets to Idle, and the next fresh contact enters dial mode instead.
    let lifted = fsm.step(&FilteredFrame::empty(3), &config, mods);
    assert_eq!(fsm.state(), FsmState::Idle);
    assert!(lifted.events.is_empty());

    let rearmed = fsm.step(&frame(4, engage), &config, mods);
    assert!(!rearmed.synthetic_lift);
    assert_eq!(
        fsm.state(),
        FsmState::Moving {
            engage_start: engage
        }
    );

    let dial_start = fsm.step(&frame(5, trigger), &config, mods);
    assert!(dial_start.synthetic_lift);
    assert_eq!(fsm.state(), FsmState::Dialing);
    assert!(dial_start.events.iter().any(|event| {
        event.event == GestureEventKind::Start && event.mode == GestureMode::Dial
    }));
}

#[test]
fn radial_gate_arms_only_from_the_outer_ring() {
    let config = config();
    let mods = ModifierFlags::default();
    let inner = point(0.0, 100.0);
    let outer = point(0.0, 600.0);

    assert!(!radial_gate_ok(0, 0, inner, config.outer_ring_units));
    assert!(radial_gate_ok(0, 0, outer, config.outer_ring_units));

    let mut inside = Fsm::new();
    inside.set_mode_override(ModeOverride::Scroll);
    let contact = inside.step(&frame(0, inner), &config, mods);
    assert_eq!(inside.state(), FsmState::Contact);
    assert!(!contact.synthetic_lift);
    assert!(contact.events.is_empty());

    // Contact is intentionally trapped until lift, even after leaving the ring.
    let escaped = inside.step(&frame(1, outer), &config, mods);
    assert_eq!(inside.state(), FsmState::Contact);
    assert!(!inside.is_gesture());
    assert!(!escaped.synthetic_lift);

    let mut outside = Fsm::new();
    outside.set_mode_override(ModeOverride::Scroll);
    let moving = outside.step(&frame(0, outer), &config, mods);
    assert_eq!(
        outside.state(),
        FsmState::Moving {
            engage_start: outer
        }
    );
    assert!(!moving.synthetic_lift);

    let reentered = outside.step(&frame(1, inner), &config, mods);
    assert_eq!(outside.state(), FsmState::Contact);
    assert!(!outside.is_gesture());
    assert!(!reentered.synthetic_lift);
}

#[test]
fn stationary_scroll_exits_back_to_moving() {
    let config = config();
    let mods = ModifierFlags::default();
    let mut fsm = Fsm::new();
    let trigger = start_scroll_gesture(&mut fsm, &config, mods);

    for step in 0..(STATIONARY_EXIT_FRAMES - 1) {
        let output = fsm.step(&frame(10 + u64::from(step), trigger), &config, mods);
        assert_eq!(fsm.state(), FsmState::Scrolling);
        assert!(!output
            .events
            .iter()
            .any(|event| event.event == GestureEventKind::End));
    }

    let exit = fsm.step(&frame(100, trigger), &config, mods);
    assert_eq!(
        fsm.state(),
        FsmState::Moving {
            engage_start: trigger
        }
    );
    assert!(exit
        .events
        .iter()
        .any(|event| event.event == GestureEventKind::Update));
    assert!(exit
        .events
        .iter()
        .any(|event| event.event == GestureEventKind::End));
}

#[test]
fn near_center_scrolling_stays_smooth_without_drops() {
    let config = config();
    let mods = ModifierFlags::default();
    let mut fsm = Fsm::new();
    let _ = start_scroll_gesture(&mut fsm, &config, mods);

    // Move inside the inner circle (r = 120 < outer_ring_units = 500) using >1mm
    // chord steps (12 deg at r=120 is ~25 units) and sweep clockwise then reverse.
    let mut ts = 10_u64;
    let mut cw_total = 0;
    for step in 1..=15 {
        let deg = 12.0 + (step as f64) * 12.0;
        let out = fsm.step(&frame(ts, point(deg, 120.0)), &config, mods);
        ts += 1;
        assert_eq!(fsm.state(), FsmState::Scrolling);
        if step >= 4 {
            assert!(
                out.wheel.vertical_hi_res < 0,
                "near-center clockwise step {step} should scroll down smoothly, got {}",
                out.wheel.vertical_hi_res
            );
        }
        cw_total += out.wheel.vertical_hi_res;
    }
    assert!(cw_total < 0);

    let mut ccw_total = 0;
    for step in 1..=18 {
        let deg = 192.0 - (step as f64) * 12.0;
        let out = fsm.step(&frame(ts, point(deg, 120.0)), &config, mods);
        ts += 1;
        assert_eq!(fsm.state(), FsmState::Scrolling);
        if step >= 6 {
            assert!(
                out.wheel.vertical_hi_res > 0,
                "near-center counterclockwise step {step} should scroll up smoothly, got {}",
                out.wheel.vertical_hi_res
            );
        }
        ccw_total += out.wheel.vertical_hi_res;
    }
    assert!(ccw_total > 0);
}

#[test]
fn two_fingers_exit_gesture_to_passthrough() {
    let config = config();
    let mods = ModifierFlags::default();
    let mut fsm = Fsm::new();
    let trigger = start_scroll_gesture(&mut fsm, &config, mods);

    let second = fsm.step(&two_finger_frame(10, trigger), &config, mods);
    assert_eq!(fsm.state(), FsmState::Debounce);
    assert!(!fsm.is_gesture());
    assert!(!fsm.suppresses_touch());
    assert!(!second.synthetic_lift);
    assert!(second
        .events
        .iter()
        .any(|event| event.event == GestureEventKind::End));

    let passthrough = fsm.step(&two_finger_frame(11, trigger), &config, mods);
    assert_eq!(fsm.state(), FsmState::Idle);
    assert!(passthrough.events.is_empty());
    assert!(!fsm.suppresses_touch());
}

fn collect_dial_detents(angles: &[f64]) -> Vec<i32> {
    let config = config();
    let mods = ModifierFlags::default();
    let mut fsm = Fsm::new();
    fsm.set_mode_override(ModeOverride::Dial);

    let armed = fsm.step(&frame(0, point(0.0, 600.0)), &config, mods);
    assert!(!armed.synthetic_lift);
    let begun = fsm.step(&frame(1, point(12.0, 600.0)), &config, mods);
    assert!(begun.synthetic_lift);
    assert_eq!(fsm.state(), FsmState::Dialing);

    let mut detents = Vec::new();
    for (index, angle) in angles.iter().enumerate() {
        let output = fsm.step(
            &frame(2 + index as u64, point(*angle, 600.0)),
            &config,
            mods,
        );
        for event in output.events {
            detents.push(event.detent);
        }
    }
    detents
}

#[test]
fn dial_detent_accumulates_in_both_directions() {
    let positive = collect_dial_detents(&[18.0, 24.0, 30.0]);
    assert_eq!(positive.iter().sum::<i32>(), 1);
    assert!(positive.contains(&1));
    assert!(!positive.contains(&-1));

    let negative = collect_dial_detents(&[6.0, 0.0, -6.0]);
    assert_eq!(negative.iter().sum::<i32>(), -1);
    assert!(negative.contains(&-1));
    assert!(!negative.contains(&1));
}

#[test]
fn smooth_scroll_emits_sub_notch_hi_res_every_small_step() {
    let mut cfg = config();
    let mods = ModifierFlags::default();
    let mut fsm = Fsm::new();
    let _ = start_scroll_gesture(&mut fsm, &cfg, mods);

    let mut total = 0;
    let mut non_zero_steps = 0;
    // Sweep 360 degrees in 2-degree increments starting from 12 deg.
    for i in 1..=180 {
        let angle = 12.0 + (i as f64) * 2.0;
        let out = fsm.step(&frame(10 + i as u64, point(angle, 600.0)), &cfg, mods);
        let delta = out.wheel.vertical_hi_res;
        assert!(
            delta <= 0,
            "clockwise scroll must stay negative/zero, got {delta}"
        );
        assert!(
            delta.abs() < 120,
            "2-deg step must emit sub-notch hi_res (<120), got {delta}"
        );
        if delta != 0 {
            non_zero_steps += 1;
        }
        total += delta;
    }
    assert!(
        non_zero_steps >= 165,
        "almost every 2-deg step after priming chord should emit hi_res, got {non_zero_steps}"
    );
    // sensitivity = 0 -> 20 notches/rev * 120 = 2400 hi_res units.
    assert!(
        (total + 2400).abs() <= 100,
        "full clockwise revolution expected ~-2400 hi_res, got {total}"
    );

    // Reversed vertical flips sign.
    cfg.reverse_vertical = true;
    let mut fsm_rev = Fsm::new();
    let _ = start_scroll_gesture(&mut fsm_rev, &cfg, mods);
    let _ = fsm_rev.step(&frame(10, point(15.0, 600.0)), &cfg, mods);
    let out_rev = fsm_rev.step(&frame(11, point(18.0, 600.0)), &cfg, mods);
    assert!(out_rev.wheel.vertical_hi_res > 0);
}

#[test]
fn bottom_start_arc_gates_scroll_at_touchdown_only() {
    let mut cfg = config();
    cfg.start_arc_enable = true;
    let mods = ModifierFlags::default();

    // Touching top (270°), left (180°), or right (0°) in the outer ring traps in Contact,
    // even if sliding into the bottom (90°) without lifting.
    for start_deg in [0.0, 180.0, 270.0] {
        let mut fsm = Fsm::new();
        fsm.set_mode_override(ModeOverride::Scroll);
        fsm.step(&frame(0, point(start_deg, 600.0)), &cfg, mods);
        assert_eq!(fsm.state(), FsmState::Contact);
        fsm.step(&frame(1, point(90.0, 600.0)), &cfg, mods);
        assert_eq!(fsm.state(), FsmState::Contact);
        assert!(!fsm.is_gesture());
    }

    // Touching bottom (90°) arms Moving, sweeping >10° enters Scrolling, and
    // circling past 180° -> 270° (top) keeps scrolling uninterrupted.
    let mut fsm = Fsm::new();
    fsm.set_mode_override(ModeOverride::Scroll);
    let armed = fsm.step(&frame(0, point(90.0, 600.0)), &cfg, mods);
    assert!(!armed.synthetic_lift);
    assert!(matches!(fsm.state(), FsmState::Moving { .. }));

    let started = fsm.step(&frame(1, point(102.0, 600.0)), &cfg, mods);
    assert!(started.synthetic_lift);
    assert_eq!(fsm.state(), FsmState::Scrolling);

    for (idx, deg) in (11..=27).map(|step| step as f64 * 10.0).enumerate() {
        let out = fsm.step(&frame(2 + idx as u64, point(deg, 600.0)), &cfg, mods);
        assert_eq!(fsm.state(), FsmState::Scrolling);
        if idx >= 1 {
            assert!(out.wheel.vertical_hi_res < 0);
        }
    }

    // Dial mode still arms anywhere on the outer ring (e.g., 0° right).
    let mut dial_fsm = Fsm::new();
    dial_fsm.set_mode_override(ModeOverride::Dial);
    dial_fsm.step(&frame(0, point(0.0, 600.0)), &cfg, mods);
    assert!(matches!(dial_fsm.state(), FsmState::Moving { .. }));
    dial_fsm.step(&frame(1, point(12.0, 600.0)), &cfg, mods);
    assert_eq!(dial_fsm.state(), FsmState::Dialing);
}
