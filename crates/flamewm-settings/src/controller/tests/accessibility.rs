use super::*;

fn accessibility_snapshot(revision: u64, key: &str, value: SettingValue) -> SettingsSnapshot {
    let mut snapshot = SettingsSnapshot::new(revision);
    snapshot.values.insert(key.to_owned(), value);
    snapshot
}

#[test]
fn toggle_twin_aria_checked_follows_the_projected_setting() {
    // Precedent: WAI-ARIA 1.2 switch role exposes state through aria-checked on the visible control.
    let (_requests, mut transport) = recording_transport();
    transport
        .responses
        .push_back(Ok(ControlResponse::Settings(accessibility_snapshot(
            1,
            "highContrast",
            SettingValue::Boolean(true),
        ))));
    let application = settings_application(transport);
    let mut document = ProbeDocument::default();
    application.sync(&mut document).expect("sync toggles");
    let checked = |id: &str| {
        document
            .attributes
            .get(&(id.to_owned(), "aria-checked".to_owned()))
            .map(String::as_str)
    };
    assert_eq!(checked("a11y-high-contrast-on"), Some("true"));
}

#[test]
fn sidebar_row_opens_the_accessibility_page_only() {
    let (_requests, mut transport) = recording_transport();
    transport
        .responses
        .push_back(Ok(ControlResponse::Settings(SettingsSnapshot::new(1))));
    let mut application = settings_application(transport);
    let mut document = ProbeDocument::default();
    application
        .handle_action(&release("settings.page.accessibility"), &mut document)
        .expect("open accessibility page");
    application.sync(&mut document).expect("sync page");
    assert!(document.visible["page-accessibility"]);
    assert!(!document.visible["page-fonts"]);
    assert!(!document.visible["page-hotkeys"]);
    assert_eq!(application.nav_index(), 11);
}

#[test]
fn sidebar_row_opens_the_dock_page_only() {
    let (_requests, mut transport) = recording_transport();
    transport
        .responses
        .push_back(Ok(ControlResponse::Settings(SettingsSnapshot::new(1))));
    let mut application = settings_application(transport);
    let mut document = ProbeDocument::default();
    application
        .handle_action(&release("settings.page.dock"), &mut document)
        .expect("open dock page");
    application.sync(&mut document).expect("sync page");
    assert!(document.visible["page-dock"]);
    assert!(!document.visible["page-taskbar"]);
    assert!(!document.visible["page-displays"]);
}

#[test]
fn accessibility_toggles_write_booleans() {
    for key in [
        "highContrast",
        "reducedMotion",
        "stickyKeys",
        "shakeToLocate",
    ] {
        let (requests, mut transport) = recording_transport();
        transport.responses.extend([
            Ok(ControlResponse::Settings(accessibility_snapshot(
                1,
                key,
                SettingValue::Boolean(false),
            ))),
            Ok(ControlResponse::Settings(accessibility_snapshot(
                2,
                key,
                SettingValue::Boolean(true),
            ))),
        ]);
        let mut application = settings_application(transport);
        let mut document = ProbeDocument::default();
        application
            .handle_action(&release(&format!("settings.toggle.{key}")), &mut document)
            .expect("toggle accessibility key");
        assert_eq!(
            written_values(&requests, key),
            vec![SettingValue::Boolean(true)],
            "{key}"
        );
    }
}

#[test]
fn night_light_schedule_shows_fixed_times_whenever_the_schedule_is_on() {
    let (_requests, mut transport) = recording_transport();
    let mut snapshot = accessibility_snapshot(1, "nightShift", SettingValue::Boolean(true));
    snapshot
        .values
        .insert("nightShiftSchedule".into(), SettingValue::Boolean(true));
    transport
        .responses
        .push_back(Ok(ControlResponse::Settings(snapshot)));
    let mut application = settings_application(transport);
    let mut document = ProbeDocument::default();
    application.sync(&mut document).expect("sync schedule");
    assert!(document.visible["night-shift-start-row"]);
    assert!(document.visible["night-shift-end-row"]);
    assert!(!document.visible.contains_key("night-shift-mode-row"));
}
