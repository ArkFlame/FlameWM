use super::*;

#[test]
fn external_decoration_change_moves_the_highlight_without_a_write() {
    let (requests, mut transport) = recording_transport();
    transport.responses.extend([
        Ok(ControlResponse::Settings(decoration_snapshot(1, "rounded"))),
        Ok(ControlResponse::Settings(decoration_snapshot(2, "squared"))),
    ]);
    let mut application = SettingsApplication::new(transport);
    let mut document = ProbeDocument::default();
    application
        .client_mut()
        .refresh_settings()
        .expect("initial snapshot");
    application
        .sync(&mut document)
        .expect("sync initial snapshot");
    assert!(document.highlighted["decoration-rounded"]);
    application
        .client_mut()
        .refresh_settings()
        .expect("external snapshot");
    application
        .sync(&mut document)
        .expect("sync external snapshot");
    assert!(
        document.highlighted["decoration-squared"],
        "external squared snapshot moves the highlight"
    );
    assert!(!document.highlighted["decoration-rounded"]);
    assert!(
        requests
            .borrow()
            .iter()
            .all(|request| !matches!(request, ControlRequest::ApplySettings(_))),
        "external sync must not write"
    );
}

fn animation_snapshot(revision: u64, key: &str, value: &str) -> SettingsSnapshot {
    let mut snapshot = SettingsSnapshot::new(revision);
    snapshot
        .values
        .insert(key.to_owned(), SettingValue::Text(value.to_owned()));
    snapshot
}

#[test]
fn legacy_global_off_shows_none_and_selecting_a_style_enables_only_that_effect() {
    let (requests, mut transport) = recording_transport();
    let mut initial = animation_snapshot(1, "startAnimation", "fade");
    initial
        .values
        .insert("animationsEnabled".into(), SettingValue::Boolean(false));
    initial.values.insert(
        "windowCloseAnimation".into(),
        SettingValue::Text("fade".into()),
    );
    let mut accepted = initial.clone();
    accepted.revision = 2;
    accepted
        .values
        .insert("animationsEnabled".into(), SettingValue::Boolean(true));
    accepted
        .values
        .insert("startAnimation".into(), SettingValue::Text("slide".into()));
    accepted.values.insert(
        "windowCloseAnimation".into(),
        SettingValue::Text("none".into()),
    );
    transport.responses.extend([
        Ok(ControlResponse::Settings(initial)),
        Ok(ControlResponse::Settings(accepted)),
    ]);
    let mut application = settings_application(transport);
    let mut document = ProbeDocument::default();
    application.sync(&mut document).expect("legacy snapshot");
    assert!(document.highlighted["start-style-none"]);
    assert!(document.highlighted["window-close-style-none"]);
    application
        .handle_action(&release("settings.startAnimation.slide"), &mut document)
        .expect("select start slide");
    let requests = requests.borrow();
    let transaction = requests
        .iter()
        .find_map(|request| match request {
            ControlRequest::ApplySettings(transaction) => Some(transaction),
            _ => None,
        })
        .expect("settings transaction");
    let value = |key| {
        transaction
            .changes
            .iter()
            .find(|change| change.key == key)
            .and_then(|change| change.value.as_ref())
    };
    assert_eq!(
        value("animationsEnabled"),
        Some(&SettingValue::Boolean(true))
    );
    assert_eq!(
        value("startAnimation"),
        Some(&SettingValue::Text("slide".into()))
    );
    assert_eq!(
        value("windowCloseAnimation"),
        Some(&SettingValue::Text("none".into()))
    );
    assert!(document.highlighted["start-style-slide"]);
    assert!(document.highlighted["window-close-style-none"]);
    assert!(crate::parse_action("settings.toggle.animationsEnabled").is_err());
}

#[test]
fn animation_style_segments_write_exact_values_and_highlight_the_snapshot() {
    let (requests, mut transport) = recording_transport();
    // Every style row is readable from the start (writes to an unread value are dropped), and each
    // reply carries the whole readable set, as the daemon's full snapshot does.
    let mut revision = 1;
    let mut current: BTreeMap<String, SettingValue> = crate::ANIMATION_STYLE_ROWS
        .iter()
        .map(|(key, options)| ((*key).to_owned(), SettingValue::Text(options[0].to_owned())))
        .collect();
    let snapshot_of = |revision: u64, values: &BTreeMap<String, SettingValue>| {
        let mut snapshot = SettingsSnapshot::new(revision);
        snapshot.values.clone_from(values);
        ControlResponse::Settings(snapshot)
    };
    transport
        .responses
        .push_back(Ok(snapshot_of(revision, &current)));
    let mut writes = Vec::new();
    for (key, values) in crate::ANIMATION_STYLE_ROWS {
        for value in values {
            revision += 1;
            current.insert(key.to_owned(), SettingValue::Text((*value).to_owned()));
            transport
                .responses
                .push_back(Ok(snapshot_of(revision, &current)));
            writes.push((key, *value));
        }
    }
    revision += 1;
    current.insert(
        "startAnimation".to_owned(),
        SettingValue::Text("fade".to_owned()),
    );
    transport
        .responses
        .push_back(Ok(snapshot_of(revision, &current)));
    let mut application = settings_application(transport);
    let mut document = ProbeDocument::default();

    for (key, value) in &writes {
        application
            .handle_action(&release(&format!("settings.{key}.{value}")), &mut document)
            .expect("animation style option");
        let (_, values) = crate::ANIMATION_STYLE_ROWS
            .iter()
            .find(|(row, _)| row == key)
            .expect("animation row");
        for option in *values {
            assert_eq!(
                document.highlighted[&crate::animation_style_node(key, option)],
                option == value,
                "{key}.{option} highlight after writing {value}"
            );
        }
    }

    let written = applied_writes(&requests);
    let expected: Vec<(String, SettingValue)> = writes
        .iter()
        .map(|(key, value)| ((*key).to_owned(), SettingValue::Text((*value).to_owned())))
        .collect();
    assert_eq!(
        written, expected,
        "each segment writes its exact key and value"
    );

    application
        .client_mut()
        .refresh_settings()
        .expect("external snapshot");
    application
        .sync(&mut document)
        .expect("sync external snapshot");
    assert!(document.highlighted[&crate::animation_style_node("startAnimation", "fade")]);
    assert!(!document.highlighted[&crate::animation_style_node("startAnimation", "none")]);
}

#[test]
fn legacy_disabled_animation_is_none_and_selecting_a_style_enables_only_that_effect() {
    let (requests, mut transport) = recording_transport();
    let mut initial = animation_snapshot(1, "minimizeAnimation", "fade");
    initial.values.insert(
        "maximizeAnimation".into(),
        SettingValue::Text("scale".into()),
    );
    initial.values.insert(
        "minimizeMaximizeCustom".into(),
        SettingValue::Boolean(false),
    );
    initial.values.insert(
        "minimizeAnimationEnabled".into(),
        SettingValue::Boolean(true),
    );
    initial.values.insert(
        "maximizeAnimationEnabled".into(),
        SettingValue::Boolean(true),
    );
    let mut accepted = initial.clone();
    accepted.revision = 2;
    accepted
        .values
        .insert("minimizeMaximizeCustom".into(), SettingValue::Boolean(true));
    accepted.values.insert(
        "maximizeAnimationEnabled".into(),
        SettingValue::Boolean(false),
    );
    transport.responses.extend([
        Ok(ControlResponse::Settings(initial)),
        Ok(ControlResponse::Settings(accepted)),
    ]);
    let mut application = settings_application(transport);
    let mut document = ProbeDocument::default();
    application.sync(&mut document).expect("legacy snapshot");
    assert!(document.highlighted["minimize-style-none"]);
    assert!(document.highlighted["maximize-style-none"]);
    application
        .handle_action(&release("settings.minimizeAnimation.fade"), &mut document)
        .expect("select fade");
    let requests = requests.borrow();
    let transaction = requests
        .iter()
        .find_map(|request| match request {
            ControlRequest::ApplySettings(transaction) => Some(transaction),
            _ => None,
        })
        .expect("one settings transaction");
    let value = |key| {
        transaction
            .changes
            .iter()
            .find(|change| change.key == key)
            .and_then(|change| change.value.as_ref())
    };
    assert_eq!(
        value("minimizeAnimation"),
        Some(&SettingValue::Text("fade".into()))
    );
    assert_eq!(
        value("minimizeMaximizeCustom"),
        Some(&SettingValue::Boolean(true))
    );
    assert_eq!(
        value("maximizeAnimationEnabled"),
        Some(&SettingValue::Boolean(false))
    );
    assert!(document.highlighted["minimize-style-fade"]);
    assert!(document.highlighted["maximize-style-none"]);
}

#[test]
fn lock_timeout_segments_write_exact_minutes_and_highlight_the_snapshot() {
    let (requests, mut transport) = recording_transport();
    // The timeout must be readable before a segment writes it; an unread value drops the write.
    transport
        .responses
        .push_back(Ok(ControlResponse::Settings(lock_snapshot(
            1,
            "lockTimeoutMinutes",
            SettingValue::Integer(15),
        ))));
    let minutes_options = [0_i64, 5, 10, 15, 30];
    for (index, minutes) in minutes_options.iter().enumerate() {
        transport
            .responses
            .push_back(Ok(ControlResponse::Settings(lock_snapshot(
                index as u64 + 2,
                "lockTimeoutMinutes",
                SettingValue::Integer(*minutes),
            ))));
    }
    let mut application = settings_application(transport);
    let mut document = ProbeDocument::default();

    for minutes in minutes_options {
        application
            .handle_action(
                &release(&format!("settings.lock.timeout.{minutes}")),
                &mut document,
            )
            .expect("lock timeout option");
        for option in minutes_options {
            assert_eq!(
                document.highlighted[&format!("lock-timeout-{option}")],
                option == minutes,
                "lock-timeout-{option} highlight after writing {minutes}"
            );
        }
    }

    let written = written_values(&requests, "lockTimeoutMinutes");
    let expected: Vec<SettingValue> = minutes_options
        .iter()
        .map(|minutes| SettingValue::Integer(*minutes))
        .collect();
    assert_eq!(
        written, expected,
        "each timeout segment writes its exact minutes"
    );
}

#[test]
fn lock_action_ids_parse_to_typed_writes_and_reject_off_list_values() {
    for (action, ok) in [
        ("settings.lock.timeout.0", true),
        ("settings.lock.timeout.30", true),
        ("settings.lock.timeout.7", false),
        ("settings.lock.timeout.-5", false),
        ("settings.lock.clock.12h", true),
        ("settings.lock.clock.13h", false),
        ("settings.lock.background.choose", true),
        ("settings.lock.background.clear", true),
        ("settings.lock.background.default", true),
        ("settings.wallpaper.default", true),
        ("settings.wallpaper.clear", true),
        ("settings.wallpaper.reset", false),
        ("settings.avatar.choose", true),
        ("settings.avatar.clear", true),
        ("settings.start-icon.choose", true),
        ("settings.start-icon.clear", true),
        ("settings.toggle.lockShowDate", true),
        ("settings.toggle.lockShowUsername", true),
        ("settings.toggle.lockOnSuspend", false),
        ("settings.color.lockbackground.preset.0", true),
        ("settings.color.lockbackground.swatch.0", false),
    ] {
        assert_eq!(crate::parse_action(action).is_ok(), ok, "{action}");
    }
}
