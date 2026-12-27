use super::*;
use flamewm_api::system::{PowerSnapshot, PowerState, ServiceAvailability};
use flamewm_ui_x11::test_support::RecordingUiDoc;

fn power() -> PowerSnapshot {
    PowerSnapshot {
        available: ServiceAvailability::Available,
        present: true,
        percent: 80,
        state: PowerState::Discharging,
        cpu_percent: None,
        power_rate_mw: None,
        time_to_empty_secs: None,
        time_to_full_secs: None,
    }
}

fn project_battery(doc: &mut RecordingUiDoc) {
    crate::projection::project_battery_menu(doc, &power(), 260.0).expect("battery menu projects");
}

fn text_of<'a>(doc: &'a RecordingUiDoc, id: &str) -> Option<&'a str> {
    doc.texts.get(id).map(String::as_str)
}

fn backlight(
    availability: ServiceAvailability,
    percent: u8,
) -> flamewm_api::system::BrightnessSnapshot {
    flamewm_api::system::BrightnessSnapshot {
        availability,
        generation: 7,
        percent,
    }
}

#[test]
fn brightness_row_shows_percent_and_dashes_when_absent() {
    let mut doc = RecordingUiDoc::default();
    crate::projection::project_brightness_row(
        &mut doc,
        &backlight(ServiceAvailability::Available, 40),
    )
    .expect("row projects");
    assert_eq!(text_of(&doc, "battery-brightness-value"), Some("40%"));
    let mut doc = RecordingUiDoc::default();
    crate::projection::project_brightness_row(
        &mut doc,
        &backlight(ServiceAvailability::Unavailable, 40),
    )
    .expect("row projects");
    assert_eq!(text_of(&doc, "battery-brightness-value"), Some("--"));
}

#[test]
fn brightness_step_clamps_and_carries_generation() {
    use flamewm_api::system::{BrightnessAction, SystemAction};
    let step = |percent, up| {
        crate::projection::brightness_step_action(
            &backlight(ServiceAvailability::Available, percent),
            up,
        )
    };
    assert_eq!(
        step(40, true),
        Some(SystemAction::SetBrightness(BrightnessAction {
            percent: 50,
            generation: 7,
        }))
    );
    assert_eq!(
        step(95, true),
        Some(SystemAction::SetBrightness(BrightnessAction {
            percent: 100,
            generation: 7,
        }))
    );
    assert_eq!(
        step(4, false),
        Some(SystemAction::SetBrightness(BrightnessAction {
            percent: 0,
            generation: 7,
        }))
    );
    assert!(step(100, true).is_none());
    assert!(step(0, false).is_none());
    assert!(crate::projection::brightness_step_action(
        &backlight(ServiceAvailability::Unavailable, 40),
        true,
    )
    .is_none());
}

#[test]
fn battery_popup_brightness_row_fits_the_popup_and_is_wired() {
    let html = include_str!("../../../../../ui/shell/battery.html");
    assert!(html.contains("data-action=\"brightness.down\""));
    assert!(html.contains("data-action=\"brightness.up\""));
    assert!(html.contains("id=\"battery-brightness-value\""));
    // Root height is 230px (title at 14px, content from 46px), matching `popup_role`'s battery size.
    assert!(
        html.contains("height:230px"),
        "popup root matches its native size"
    );
    // Brightness row spans top 136..154 inside the 184px card, which sits 32px below the header.
    assert!(html.contains("top:136px; width:272px; height:18px"));
}

// REGRESSION: the battery card carries no microphone control and no CPU readout; only the
// battery status, power profile and brightness rows stay.
// MUTATION: re-adding a microphone or CPU node, a data-action for it, or dropping the brightness
// and status nodes fails here.
#[test]
fn battery_popup_has_no_microphone_or_cpu_node() {
    let html = include_str!("../../../../../ui/shell/battery.html");
    for absent in [
        "battery-input",
        "battery-cpu",
        "Microphone",
        "CPU usage",
        "data-action=\"input.",
        "aria-label=",
    ] {
        assert!(
            !html.contains(absent),
            "{absent} must not be in the battery card"
        );
    }
    for present in [
        "id=\"battery-popup\"",
        "id=\"battery-percent\"",
        "id=\"battery-state\"",
        "id=\"battery-rate\"",
        "id=\"battery-time-to-empty\"",
        "id=\"battery-time-to-full\"",
        "id=\"battery-profile\"",
        "id=\"battery-brightness-value\"",
        "data-action=\"power.profile.cycle\"",
        "data-action=\"brightness.down\"",
        "data-action=\"brightness.up\"",
    ] {
        assert!(
            html.contains(present),
            "{present} must stay in the battery card"
        );
    }
}

#[test]
fn battery_projection_writes_no_microphone_or_cpu_id() {
    let mut doc = RecordingUiDoc::default();
    project_battery(&mut doc);
    assert_eq!(text_of(&doc, "battery-percent"), Some("80%"));
    for absent in ["battery-input-value", "battery-input-mute", "battery-cpu"] {
        assert_eq!(text_of(&doc, absent), None, "{absent} must not be written");
    }
}

fn profiles(
    active: Option<flamewm_api::system::PowerProfile>,
) -> flamewm_api::system::PowerProfilesSnapshot {
    use flamewm_api::system::PowerProfile::*;
    flamewm_api::system::PowerProfilesSnapshot {
        available: true,
        active,
        profiles: vec![PowerSaver, Balanced, Performance],
    }
}

#[test]
fn power_profile_row_shows_active_label_and_dashes_when_absent() {
    use flamewm_api::system::PowerProfile::Balanced;
    let mut doc = RecordingUiDoc::default();
    crate::projection::project_power_profile_row(&mut doc, &profiles(Some(Balanced)))
        .expect("row projects");
    assert_eq!(text_of(&doc, "battery-profile"), Some("Balanced"));
    let mut doc = RecordingUiDoc::default();
    crate::projection::project_power_profile_row(&mut doc, &Default::default())
        .expect("row projects");
    assert_eq!(text_of(&doc, "battery-profile"), Some("--"));
}

#[test]
fn power_profile_cycle_wraps_through_offered_profiles() {
    use flamewm_api::system::{PowerProfile, SystemAction};
    let next = |active| match crate::projection::power_profile_cycle_action(&profiles(Some(active)))
    {
        Some(SystemAction::SetPowerProfile(profile)) => profile,
        other => panic!("unexpected action {other:?}"),
    };
    assert_eq!(next(PowerProfile::PowerSaver), PowerProfile::Balanced);
    assert_eq!(next(PowerProfile::Performance), PowerProfile::PowerSaver);
    assert!(crate::projection::power_profile_cycle_action(&Default::default()).is_none());
}

#[test]
fn battery_kind_wire_name_and_popup_root_are_battery() {
    assert_eq!(QuickControlKind::Battery.as_str(), "battery");
    assert_eq!(
        popup::role_for_kind(QuickControlKind::Battery).intrinsic_node_id(),
        "battery-popup"
    );
}

#[test]
fn battery_artifact_decodes_and_projects_on_the_real_document() {
    let mut document = decode_document(BATTERY_ARTIFACT).expect("battery artifact must decode");
    document
        .visible("battery-popup", true)
        .expect("battery root must resolve");
    crate::projection::project_battery_menu(&mut document, &power(), 260.0)
        .expect("battery menu projects on the compiled document");
}
