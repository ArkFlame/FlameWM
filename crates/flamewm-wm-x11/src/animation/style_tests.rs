use super::*;
use flamewm_api::settings::{SettingValue, SettingsSnapshot};

fn snapshot(entries: &[(&str, SettingValue)]) -> SettingsSnapshot {
    let mut snapshot = SettingsSnapshot::new(1);
    for (key, value) in entries {
        snapshot.values.insert((*key).into(), value.clone());
    }
    snapshot
}

fn text(value: &str) -> SettingValue {
    SettingValue::Text(value.to_owned())
}

#[test]
fn open_capture_requires_client_pixels_not_only_titlebar() {
    let (w, h, top) = (8u32, 8u32, 2u32);
    let mut pixels = vec![0u8; (w * h * 4) as usize];
    // The frame titlebar is already colorful while the application body
    // has not painted; this must NOT start a partially filled scale.
    pixels[0..4].copy_from_slice(&[255, 60, 70, 255]);
    assert!(!is_blank_capture(&pixels));
    assert!(is_unpainted_client_capture(&pixels, w, h, top));
    let offset = ((top + 2) * w * 4 + 4 * 4) as usize;
    pixels[offset..offset + 4].copy_from_slice(&[100, 200, 50, 255]);
    assert!(!is_unpainted_client_capture(&pixels, w, h, top));
}

#[test]
fn missing_style_keys_keep_defaults() {
    let mapped = settings_from_snapshot(&SettingsSnapshot::new(1));
    assert_eq!(mapped, Settings::DEFAULT);
    assert_eq!(mapped.minimize, Settings::DEFAULT.minimize);
    assert_eq!(mapped.maximize, Style::None);
    assert_eq!(mapped.open, Style::None);
}

#[test]
fn each_effect_parses_its_own_style_values() {
    let mapped = settings_from_snapshot(&snapshot(&[
        ("minimizeAnimation", text("fade")),
        ("maximizeAnimation", text("none")),
        ("windowOpenAnimation", text("fade")),
    ]));
    assert_eq!(mapped.minimize, Style::Fade);
    assert_eq!(mapped.maximize, Style::None);
    assert_eq!(mapped.open, Style::Fade);

    let mapped = settings_from_snapshot(&snapshot(&[
        ("minimizeAnimation", text("magic-lamp")),
        ("maximizeAnimation", text("fade")),
        ("windowOpenAnimation", text("none")),
    ]));
    assert_eq!(mapped.minimize, Style::MagicLamp);
    assert_eq!(mapped.maximize, Style::Fade);
    assert_eq!(mapped.open, Style::None);
}

#[test]
fn style_not_offered_for_an_effect_keeps_its_default() {
    let mapped = settings_from_snapshot(&snapshot(&[
        ("minimizeAnimation", text("scale")),
        ("windowOpenAnimation", text("magic-lamp")),
        ("maximizeAnimation", SettingValue::Integer(3)),
    ]));
    assert_eq!(mapped.minimize, Settings::DEFAULT.minimize);
    assert_eq!(mapped.open, Style::None);
    assert_eq!(mapped.maximize, Style::None);
}

#[test]
fn legacy_enabled_flag_false_forces_none_over_style() {
    let mapped = settings_from_snapshot(&snapshot(&[
        ("minimizeAnimationEnabled", SettingValue::Boolean(false)),
        ("minimizeAnimation", text("fade")),
        ("maximizeAnimationEnabled", SettingValue::Boolean(false)),
        ("maximizeAnimation", text("fade")),
        ("windowOpenAnimationEnabled", SettingValue::Boolean(false)),
        ("windowOpenAnimation", text("fade")),
    ]));
    assert_eq!(mapped.minimize, Style::None);
    assert_eq!(mapped.open, Style::None);
    assert_eq!(mapped.maximize, Style::None);
}

#[test]
fn master_flag_false_is_timeline_gate_and_speed_is_kept() {
    let mapped = settings_from_snapshot(&snapshot(&[
        ("animationsEnabled", SettingValue::Boolean(false)),
        ("animationSpeed", SettingValue::Integer(50)),
        ("minimizeAnimation", text("fade")),
    ]));
    assert!(!mapped.enabled);
    assert_eq!(mapped.speed, 50);
    assert_eq!(mapped.minimize, Style::Fade);
    assert!(!Animator::new(true, mapped).wants(Effect::Minimize));
}

#[test]
fn effect_style_selects_the_group_for_each_effect() {
    let settings = Settings {
        minimize: Style::Fade,
        maximize: Style::MagicLamp,
        open: Style::None,
        ..Settings::DEFAULT
    };
    assert_eq!(effect_style(settings, Effect::Minimize), Style::Fade);
    assert_eq!(effect_style(settings, Effect::Restore), Style::Fade);
    assert_eq!(effect_style(settings, Effect::Maximize), Style::MagicLamp);
    assert_eq!(effect_style(settings, Effect::Unmaximize), Style::MagicLamp);
    assert_eq!(effect_style(settings, Effect::Open), Style::None);
}

#[test]
fn close_style_defaults_to_fade_and_accepts_only_none_or_fade() {
    assert_eq!(
        settings_from_snapshot(&snapshot(&[])).close,
        Settings::DEFAULT.close
    );
    let none = settings_from_snapshot(&snapshot(&[("windowCloseAnimation", text("none"))]));
    assert_eq!(none.close, Style::None);
    assert_eq!(effect_style(none, Effect::Close), Style::None);
    let fade = settings_from_snapshot(&snapshot(&[("windowCloseAnimation", text("fade"))]));
    assert_eq!(effect_style(fade, Effect::Close), Style::Fade);
    for not_offered in ["scale", "magic-lamp", "Fade", ""] {
        let mapped =
            settings_from_snapshot(&snapshot(&[("windowCloseAnimation", text(not_offered))]));
        assert_eq!(
            mapped.close,
            Settings::DEFAULT.close,
            "{not_offered} keeps the default"
        );
    }
}

#[test]
fn close_is_gated_by_global_flag_and_speed_only() {
    let disabled = settings_from_snapshot(&snapshot(&[
        ("animationsEnabled", SettingValue::Boolean(false)),
        ("windowCloseAnimation", text("fade")),
    ]));
    let t0 = Instant::now();
    let mut off = Animator::new(true, disabled);
    assert!(!off.wants(Effect::Close));
    assert_eq!(off.start(7, Effect::Close, t0), Begin::Immediate);

    let none = settings_from_snapshot(&snapshot(&[("windowCloseAnimation", text("none"))]));
    assert_eq!(
        Animator::new(true, none).start(7, Effect::Close, t0),
        Begin::Immediate
    );

    assert_eq!(
        Animator::new(
            false,
            Settings {
                close: Style::Fade,
                ..Settings::DEFAULT
            }
        )
        .start(7, Effect::Close, t0),
        Begin::Immediate
    );

    let slow = settings_from_snapshot(&snapshot(&[
        ("animationSpeed", SettingValue::Integer(50)),
        ("windowCloseAnimation", text("fade")),
    ]));
    let just_after_base = t0 + Duration::from_millis(u64::from(CLOSE_MS) + 1);
    let mut slow_animator = Animator::new(true, slow);
    assert_eq!(slow_animator.start(7, Effect::Close, t0), Begin::Started);
    let slow_ticks = slow_animator.tick(just_after_base);
    assert!(
        !slow_ticks
            .iter()
            .any(|tick| matches!(tick, Tick::Complete { .. })),
        "0.5x runs longer"
    );

    let mut normal = Animator::new(
        true,
        Settings {
            close: Style::Fade,
            ..Settings::DEFAULT
        },
    );
    assert_eq!(normal.start(7, Effect::Close, t0), Begin::Started);
    assert_eq!(
        normal.tick(just_after_base),
        vec![Tick::Complete {
            client: 7,
            effect: Effect::Close
        }]
    );
}

#[test]
fn only_a_running_close_survives_unmanage() {
    assert!(survives_unmanage(Some(Effect::Close)));
    assert!(!survives_unmanage(Some(Effect::Minimize)));
    assert!(!survives_unmanage(None));
}

#[test]
fn animator_refuses_effects_whose_style_is_none() {
    let settings = Settings {
        open: Style::None,
        minimize: Style::Fade,
        ..Settings::DEFAULT
    };
    let animator = Animator::new(true, settings);
    assert_eq!(animator.style(Effect::Minimize), Style::Fade);
    assert!(animator.wants(Effect::Minimize));
    assert_eq!(animator.style(Effect::Open), Style::None);
    assert!(!animator.wants(Effect::Open));
}
