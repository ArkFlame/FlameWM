use super::*;
use std::time::Duration;

const ON: Settings = Settings {
    minimize: Style::MagicLamp,
    close: Style::Fade,
    ..Settings::DEFAULT
};

fn animator() -> Animator {
    Animator::new(true, ON)
}

fn completes(ticks: &[Tick]) -> Vec<(u32, Effect)> {
    ticks
        .iter()
        .filter_map(|t| match *t {
            Tick::Complete { client, effect } => Some((client, effect)),
            Tick::Frame { .. } => None,
        })
        .collect()
}

#[test]
fn minimize_completes_once_then_is_silent() {
    let t0 = Instant::now();
    let mut a = animator();
    assert_eq!(a.start(7, Effect::Minimize, t0), Begin::Started);
    let late = t0 + Duration::from_secs(5);
    assert_eq!(completes(&a.tick(late)), vec![(7, Effect::Minimize)]);
    assert!(completes(&a.tick(late)).is_empty(), "no second commit");
    assert!(!a.is_active());
}

#[test]
fn rapid_repeat_of_same_effect_is_a_no_op() {
    let t0 = Instant::now();
    let mut a = animator();
    assert_eq!(a.start(7, Effect::Minimize, t0), Begin::Started);
    assert_eq!(a.start(7, Effect::Minimize, t0), Begin::AlreadyInFlight);
    let done = completes(&a.tick(t0 + Duration::from_secs(5)));
    assert_eq!(done, vec![(7, Effect::Minimize)], "exactly one commit");
}

#[test]
fn cancel_returns_effect_and_never_completes() {
    let t0 = Instant::now();
    let mut a = animator();
    a.start(7, Effect::Minimize, t0);
    assert_eq!(a.cancel(7), Some(Effect::Minimize));
    assert_eq!(a.cancel(7), None);
    assert_eq!(completes(&a.tick(t0 + Duration::from_secs(5))).len(), 0);
    assert!(!a.is_active());
}

#[test]
fn cancel_all_drains_every_flight_once() {
    let t0 = Instant::now();
    let mut a = Animator::new(
        true,
        Settings {
            open: Style::Scale,
            ..ON
        },
    );
    a.start(1, Effect::Minimize, t0);
    a.start(2, Effect::Open, t0);
    let mut drained = a.cancel_all();
    drained.sort_by_key(|(c, _)| *c);
    assert_eq!(drained, vec![(1, Effect::Minimize), (2, Effect::Open)]);
    assert_eq!(a.cancel_all().len(), 0);
    assert!(!a.is_active());
}

#[test]
fn disabled_path_creates_no_flight_and_no_timer_state() {
    let t0 = Instant::now();
    let mut a = Animator::new(
        true,
        Settings {
            enabled: false,
            ..ON
        },
    );
    assert_eq!(a.start(7, Effect::Minimize, t0), Begin::Immediate);
    assert!(!a.is_active());
    assert_eq!(a.tick(t0).len(), 0);
}

#[test]
fn per_effect_flag_gates_only_that_effect() {
    let t0 = Instant::now();
    let mut a = Animator::new(
        true,
        Settings {
            maximize: Style::None,
            ..ON
        },
    );
    assert_eq!(a.start(7, Effect::Maximize, t0), Begin::Immediate);
    assert_eq!(a.start(7, Effect::Minimize, t0), Begin::Started);
}

#[test]
fn missing_capability_is_immediate_and_logged_once() {
    let t0 = Instant::now();
    let mut a = Animator::new(false, ON);
    assert_eq!(a.start(7, Effect::Minimize, t0), Begin::Immediate);
    assert!(!a.is_active());
    let first = a.take_capability_log().expect("first log line");
    assert!(first.contains("xrender_transform=false"));
    assert!(a.take_capability_log().is_none());
}

#[test]
fn restore_during_minimize_reverses_without_double_completion() {
    let t0 = Instant::now();
    let mut a = animator();
    a.start(7, Effect::Minimize, t0);
    let mid = t0 + Duration::from_millis(100);
    assert_eq!(a.start(7, Effect::Restore, mid), Begin::Reversed);
    let end = t0 + Duration::from_secs(5);
    assert_eq!(completes(&a.tick(end)), vec![(7, Effect::Restore)]);
    assert_eq!(completes(&a.tick(end)).len(), 0);
}

#[test]
fn reversed_frames_return_toward_start() {
    let t0 = Instant::now();
    let mut a = animator();
    a.start(7, Effect::Minimize, t0);
    let forward_end = t0 + Duration::from_millis(200);
    let p_forward = match a.tick(forward_end)[0] {
        Tick::Frame { progress, .. } => progress,
        other @ Tick::Complete { .. } => panic!("expected frame, got {other:?}"),
    };
    a.start(7, Effect::Restore, forward_end);
    let p_back = match a.tick(forward_end + Duration::from_millis(1))[0] {
        Tick::Frame { progress, .. } => progress,
        other @ Tick::Complete { .. } => panic!("expected frame, got {other:?}"),
    };
    assert!(p_back <= p_forward, "reverse must not jump forward");
}

#[test]
fn minimize_target_prefers_icon_geometry() {
    let out = Rect {
        x: 0,
        y: 0,
        width: 1920,
        height: 1080,
    };
    let icon = Rect {
        x: 40,
        y: 1050,
        width: 32,
        height: 24,
    };
    assert_eq!(minimize_target(Some(icon), out), icon);
}

#[test]
fn minimize_target_ignores_icon_geometry_from_another_output() {
    let left = Rect {
        x: 0,
        y: 0,
        width: 1920,
        height: 1080,
    };
    let right = Rect {
        x: 1920,
        y: 0,
        width: 1280,
        height: 720,
    };
    let left_icon = Rect {
        x: 80,
        y: 1036,
        width: 40,
        height: 40,
    };
    assert!(icon_target_matches_output(left_icon, left));
    assert!(!icon_target_matches_output(left_icon, right));
    assert_eq!(
        minimize_target(
            icon_target_matches_output(left_icon, right).then_some(left_icon),
            right
        ),
        Rect {
            x: 2560,
            y: 719,
            width: 1,
            height: 1
        },
    );
}

#[test]
fn minimize_target_fallback_is_taskbar_center_not_origin() {
    let out = Rect {
        x: 1920,
        y: 0,
        width: 1920,
        height: 1080,
    };
    let empty = Rect {
        x: 0,
        y: 0,
        width: 0,
        height: 0,
    };
    let t = minimize_target(Some(empty), out);
    assert_eq!(t, minimize_target(None, out));
    assert_eq!(t.x, 1920 + 960);
    assert_eq!(t.y, 1079);
    assert_ne!((t.x, t.y), (0, 0));
}

#[test]
fn settings_map_keys_and_keep_defaults_for_missing_values() {
    use flamewm_api::settings::{SettingValue, SettingsSnapshot};
    let mut snapshot = SettingsSnapshot::new(1);
    snapshot
        .values
        .insert("animationsEnabled".into(), SettingValue::Boolean(false));
    snapshot
        .values
        .insert("animationSpeed".into(), SettingValue::Integer(50));
    snapshot.values.insert(
        "maximizeAnimationEnabled".into(),
        SettingValue::Boolean(false),
    );
    let mapped = settings_from_snapshot(&snapshot);
    assert!(!mapped.enabled);
    assert_eq!(mapped.speed, 50);
    assert_eq!(mapped.maximize, Style::None);
    assert_eq!(
        mapped.minimize,
        Settings::DEFAULT.minimize,
        "missing keys keep the default"
    );
    assert_eq!(
        mapped.open,
        Style::None,
        "window-open animation defaults off"
    );
    assert_eq!(
        settings_from_snapshot(&SettingsSnapshot::new(1)),
        Settings::DEFAULT
    );
}

#[test]
fn linger_holds_until_deadline_and_remove_drops_early() {
    let t0 = Instant::now();
    let mut linger = Linger::default();
    linger.hold(7, "overlay", t0);
    linger.expire(t0 + Duration::from_millis(LINGER_MS - 1));
    assert!(
        !linger.is_empty(),
        "the overlay stays up until the client has had time to paint"
    );
    linger.expire(t0 + Duration::from_millis(LINGER_MS));
    assert!(linger.is_empty(), "the hold ends at its deadline");
    linger.hold(7, "overlay", t0);
    linger.remove(7);
    assert!(
        linger.is_empty(),
        "input, unmap or destroy drops the hold at once"
    );
}

#[test]
fn restore_overlay_starts_at_target_and_ends_at_window() {
    assert_eq!(overlay_t(0.0, true), 1.0, "restore begins at the icon");
    assert_eq!(overlay_t(1.0, true), 0.0, "restore ends at the window");
    assert_eq!(overlay_t(0.25, false), 0.25, "minimize is not mirrored");
}

#[test]
fn running_reports_the_flight_effect_until_it_completes() {
    let t0 = Instant::now();
    let mut a = animator();
    assert_eq!(a.running(7), None);
    a.start(7, Effect::Minimize, t0);
    assert_eq!(a.running(7), Some(Effect::Minimize));
    a.tick(t0 + Duration::from_secs(5));
    assert_eq!(a.running(7), None);
}

#[test]
fn unmaximize_is_gated_by_maximize_flag_and_completes_once() {
    let t0 = Instant::now();
    let mut off = Animator::new(
        true,
        Settings {
            maximize: Style::None,
            ..ON
        },
    );
    assert_eq!(off.start(7, Effect::Unmaximize, t0), Begin::Immediate);
    let mut a = Animator::new(
        true,
        Settings {
            maximize: Style::Scale,
            ..ON
        },
    );
    assert_eq!(a.start(7, Effect::Unmaximize, t0), Begin::Started);
    assert_eq!(a.running(7), Some(Effect::Unmaximize));
    let late = t0 + Duration::from_secs(5);
    assert_eq!(completes(&a.tick(late)), vec![(7, Effect::Unmaximize)]);
    assert!(completes(&a.tick(late)).is_empty(), "no second commit");
}

#[test]
fn maximize_and_unmaximize_do_not_reverse_each_other() {
    let t0 = Instant::now();
    let mut a = Animator::new(
        true,
        Settings {
            maximize: Style::Scale,
            ..ON
        },
    );
    assert_eq!(a.start(7, Effect::Maximize, t0), Begin::Started);
    assert_eq!(a.start(7, Effect::Unmaximize, t0), Begin::AlreadyInFlight);
    assert_eq!(a.running(7), Some(Effect::Maximize));
}

#[test]
fn capture_cache_evicts_oldest_past_entry_cap() {
    let mut cache: CaptureCache<u32> = CaptureCache::default();
    for client in 0..(CAPTURE_CACHE_MAX_ENTRIES as u32 + 2) {
        cache.insert(client, client, 1024);
    }
    assert_eq!(cache.len(), CAPTURE_CACHE_MAX_ENTRIES);
    assert_eq!(cache.take(0), None, "oldest evicted");
    assert_eq!(cache.take(1), None, "second oldest evicted");
    assert_eq!(cache.take(2), Some(2));
    assert_eq!(cache.bytes(), (CAPTURE_CACHE_MAX_ENTRIES - 1) * 1024);
}

#[test]
fn capture_cache_evicts_oldest_past_byte_cap() {
    let mut cache: CaptureCache<&str> = CaptureCache::default();
    let half = CAPTURE_CACHE_MAX_BYTES / 2;
    cache.insert(1, "a", half);
    cache.insert(2, "b", half);
    cache.insert(3, "c", half);
    assert!(cache.bytes() <= CAPTURE_CACHE_MAX_BYTES);
    assert_eq!(cache.take(1), None);
    assert_eq!(cache.take(3), Some("c"));
}

#[test]
fn capture_cache_rejects_oversize_and_drops_on_remove() {
    let mut cache: CaptureCache<u8> = CaptureCache::default();
    cache.insert(1, 1, CAPTURE_CACHE_MAX_BYTES + 1);
    assert!(cache.is_empty(), "single oversize capture is never kept");
    cache.insert(2, 2, 100);
    cache.remove(2);
    assert_eq!(cache.len(), 0);
    assert_eq!(cache.bytes(), 0);
}

#[test]
fn capture_cache_reinsert_replaces_without_double_counting() {
    let mut cache: CaptureCache<u8> = CaptureCache::default();
    cache.insert(5, 1, 300);
    cache.insert(5, 2, 200);
    assert_eq!(cache.len(), 1);
    assert_eq!(cache.bytes(), 200);
    assert_eq!(cache.take(5), Some(2));
    assert_eq!(cache.bytes(), 0);
}

#[test]
fn blank_capture_is_one_solid_colour() {
    assert!(is_blank_capture(&[]));
    assert!(is_blank_capture(&[1, 2, 3, 255, 1, 2, 3, 255]));
    assert!(!is_blank_capture(&[1, 2, 3, 255, 9, 2, 3, 255]));
}

#[test]
fn open_gate_arming_starts_nothing_until_a_non_blank_expose() {
    let t0 = Instant::now();
    let mut a = Animator::new(
        true,
        Settings {
            open: Style::Scale,
            ..ON
        },
    );
    let mut gate = OpenGate::default();
    gate.arm(7);
    assert!(gate.is_armed(7));
    assert_eq!(
        a.running(7),
        None,
        "arming must not start a flight or delay the map"
    );
    // First Expose paints blank: spend an attempt, do not start.
    assert!(!gate.attempt(7, true));
    assert!(gate.is_armed(7));
    // Next Expose is paintable: start exactly once and disarm.
    assert!(gate.attempt(7, false));
    assert!(!gate.is_armed(7));
    assert_eq!(a.start(7, Effect::Open, t0), Begin::Started);
}

#[test]
fn open_gate_gives_up_after_blank_attempts_and_clear_cancels_pending() {
    let mut gate = OpenGate::default();
    gate.arm(1);
    for _ in 0..OPEN_CAPTURE_ATTEMPTS {
        assert!(!gate.attempt(1, true));
    }
    assert!(
        !gate.is_armed(1),
        "a never-painting window is not retried forever"
    );
    assert!(
        !gate.attempt(1, false),
        "no pending effect after exhaustion"
    );
    gate.arm(2);
    gate.clear(2);
    assert!(
        !gate.attempt(2, false),
        "input or unmap before the expose cancels the open"
    );
}

#[test]
fn open_wants_requires_enabled_capable_and_flag() {
    let enabled = Settings {
        open: Style::Scale,
        ..Settings::DEFAULT
    };
    let on = Animator::new(true, enabled);
    assert!(on.wants(Effect::Open));
    let flag_off = Animator::new(
        true,
        Settings {
            open: Style::None,
            ..enabled
        },
    );
    assert!(!flag_off.wants(Effect::Open));
    let no_cap = Animator::new(false, enabled);
    assert!(!no_cap.wants(Effect::Open));
    let disabled = Animator::new(
        true,
        Settings {
            enabled: false,
            ..enabled
        },
    );
    assert!(!disabled.wants(Effect::Open));
}

#[test]
fn open_start_rect_is_smaller_and_centred_on_the_window() {
    let outer = Rect {
        x: 300,
        y: 200,
        width: 300,
        height: 200,
    };
    let start = open_start_rect(outer);
    assert!(
        start.width < outer.width && start.height < outer.height,
        "scales up from smaller"
    );
    assert!(
        f64::from(start.width) < f64::from(outer.width) * 0.9,
        "below the 0.9x threshold"
    );
    assert_eq!(
        start.x + start.width / 2,
        outer.x + outer.width / 2,
        "horizontally centred"
    );
    assert_eq!(
        start.y + start.height / 2,
        outer.y + outer.height / 2,
        "vertically centred"
    );
}
