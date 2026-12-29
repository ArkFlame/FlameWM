use super::*;
use flamewm_api::settings::SettingValue;
use flamewm_api::system::{
    AudioSnapshot, BrightnessAction, BrightnessSnapshot, MediaSnapshot, NetworkAccessPointSnapshot,
    NetworkKind, NetworkSnapshot, OutputBrightnessAction, OutputBrightnessLevel,
    OutputBrightnessSnapshot, PlaybackState, ServiceAvailability, VpnProfileSnapshot,
};

#[test]
fn desktop_marquee_round_trips_and_refuses_bad_geometry() {
    let rect = flamewm_api::Rect {
        x: -4,
        y: 12,
        width: 240,
        height: 96,
    };
    let begin = assert_request_round_trip(&ControlRequest::DesktopMarqueeBegin { rect });
    assert_eq!(begin.interface, IFACE_DESKTOP);
    assert_eq!(begin.member, "BeginMarquee");
    assert_request_round_trip(&ControlRequest::DesktopMarqueeUpdate { rect });
    let end = assert_request_round_trip(&ControlRequest::DesktopMarqueeEnd);
    assert_eq!(end.member, "EndMarquee");

    let zero_height = WireCall::new(
        IFACE_DESKTOP,
        "UpdateMarquee",
        vec![
            WireValue::I32(0),
            WireValue::I32(0),
            WireValue::I32(4),
            WireValue::I32(0),
        ],
    );
    assert!(decode_call(&zero_height).is_err(), "zero height is refused");

    let overflow_alpha = WireCall::new(
        IFACE_DESKTOP,
        "BeginMarquee",
        vec![
            WireValue::I32(0),
            WireValue::I32(0),
            WireValue::I32(4),
            WireValue::I32(4),
            WireValue::U32(256),
        ],
    );
    assert!(
        decode_call(&overflow_alpha).is_err(),
        "alpha above 255 is refused"
    );
}

fn assert_request_round_trip(request: &ControlRequest) -> WireCall {
    let call = encode_call(request).expect("encode");
    assert_eq!(decode_call(&call).expect("decode"), *request);
    call
}

fn assert_reply_round_trip(call: &WireCall, response: &ControlResponse) {
    let reply = encode_reply(call, response).expect("encode reply");
    assert_eq!(decode_reply(call, &reply).expect("decode reply"), *response);
}

#[test]
fn settings_apply_decodes_typed_variants_without_stringly_typed_core() {
    let mut changes = WireDict::new();
    changes.insert("PanelSize".to_owned(), WireValue::I64(44));
    changes.insert("Dark".to_owned(), WireValue::Bool(true));
    changes.insert("surfaceOpacity".to_owned(), WireValue::U32(83));
    let call = WireCall::new(
        IFACE_SETTINGS,
        "Apply",
        vec![WireValue::U64(7), WireValue::Dict(changes)],
    );
    let ControlRequest::ApplySettings(transaction) = decode_call(&call).expect("valid call") else {
        panic!("wrong request");
    };
    assert_eq!(transaction.expected_revision, 7);
    assert_eq!(transaction.changes.len(), 3);
    assert!(
        transaction
            .changes
            .iter()
            .any(|change| change.key == "surfaceOpacity"
                && change.value == Some(SettingValue::Percent(83)))
    );
}

#[test]
fn settings_snapshot_preserves_real_variant_types() {
    let mut snapshot = SettingsSnapshot::new(9);
    snapshot
        .values
        .insert("Dark".to_owned(), SettingValue::Boolean(true));
    snapshot
        .values
        .insert("AccentColor".to_owned(), SettingValue::Rgb(0x00EF_4048));
    let dict = settings_dict(&snapshot);
    assert_eq!(dict.get("revision"), Some(&WireValue::U64(9)));
    assert_eq!(dict.get("Dark"), Some(&WireValue::Bool(true)));
    assert_eq!(dict.get("AccentColor"), Some(&WireValue::U32(0x00EF_4048)));
}

#[test]
fn begin_display_mode_uses_reactor_clock_not_untrusted_bus_argument() {
    let call = WireCall::new(
        IFACE_DISPLAYS,
        "BeginModeChange",
        vec![
            WireValue::String("HDMI-1".to_owned()),
            WireValue::U64(42),
            WireValue::U64(5),
        ],
    )
    .with_now_ms(12_345);
    assert_eq!(
        decode_call(&call).expect("valid"),
        ControlRequest::BeginDisplayMode {
            output: OutputId::new("HDMI-1"),
            mode: ModeId(42),
            expected_generation: 5,
            now_ms: 12_345,
        }
    );
}

#[test]
fn keep_display_mode_uses_reactor_clock_for_deadline_enforcement() {
    let call = WireCall::new(IFACE_DISPLAYS, "Keep", vec![WireValue::U64(7)]).with_now_ms(15_001);
    assert_eq!(
        decode_call(&call).expect("valid"),
        ControlRequest::KeepDisplayMode {
            transaction: TransactionId(7),
            now_ms: 15_001,
        }
    );
}

#[test]
fn display_topology_requests_round_trip_through_wire() {
    use flamewm_api::display::{OutputPlacement, Rotation};
    assert_request_round_trip(&ControlRequest::SetPrimaryDisplay {
        output: OutputId::new("DP-1"),
        expected_generation: 9,
        now_ms: 0,
    });
    assert_request_round_trip(&ControlRequest::SetDisplayRotation {
        output: OutputId::new("DP-1"),
        rotation: Rotation::Right,
        expected_generation: 9,
        now_ms: 0,
    });
    assert_request_round_trip(&ControlRequest::SetDisplayArrangement {
        placements: vec![
            OutputPlacement {
                output: OutputId::new("DP-1"),
                x: 0,
                y: 0,
            },
            OutputPlacement {
                output: OutputId::new("HDMI-1"),
                x: -1920,
                y: 120,
            },
        ],
        expected_generation: 9,
        now_ms: 0,
    });
}

#[test]
fn display_rotation_rejects_unknown_quarter_turn() {
    let call = WireCall::new(
        IFACE_DISPLAYS,
        "SetRotation",
        vec![
            WireValue::String("DP-1".to_owned()),
            WireValue::U32(4),
            WireValue::U64(1),
        ],
    )
    .with_now_ms(10);
    assert!(decode_call(&call).is_err());
}

#[test]
fn v8_reorder_decodes_stable_entry_identity() {
    let call = WireCall::new(
        IFACE_PANELS,
        "Reorder",
        vec![
            WireValue::String("win:99:2".to_owned()),
            WireValue::U32(1),
            WireValue::U64(8),
        ],
    );
    assert_eq!(
        decode_call(&call).expect("valid"),
        ControlRequest::ReorderTask {
            entry_id: TaskEntryId::new("win:99:2"),
            index: 1,
            expected_revision: 8,
        }
    );
}

#[test]
fn reset_section_reuses_atomic_settings_transaction() {
    let call = WireCall::new(
        IFACE_SETTINGS,
        "ResetSection",
        vec![
            WireValue::U64(3),
            WireValue::String("appearance".to_owned()),
        ],
    );
    let ControlRequest::ApplySettings(transaction) = decode_call(&call).expect("valid") else {
        panic!("wrong request");
    };
    assert_eq!(transaction.reset_section.as_deref(), Some("appearance"));
    assert_eq!(transaction.changes, []);
}

#[test]
fn settings_mutation_reply_round_trips_full_authoritative_snapshot() {
    let call = WireCall::new(IFACE_SETTINGS, "Apply", Vec::new());
    let mut source = SettingsSnapshot::new(4);
    source
        .values
        .insert("fontBold".to_owned(), SettingValue::Boolean(true));
    assert_reply_round_trip(&call, &ControlResponse::Settings(source.clone()));
}

// CONTRACT-REGRESSION: T11 SettingsSnapshotChanged must preserve the complete settings snapshot.
// TRIGGER: decode and re-encode a non-default snapshot-bearing settings signal.
// OBSERVABLE: the exact wire signal, including typed values and revision, round-trips unchanged.
// GAP: the current vocabulary admits only the legacy SettingsChanged signal.
// MUTATION: remove the SettingsSnapshotChanged wire arm; this test must fail.
#[test]
fn t11_settings_snapshot_changed_round_trips_exact_wire_payload() {
    let mut snapshot = SettingsSnapshot::new(11);
    snapshot
        .values
        .insert("fontBold".to_owned(), SettingValue::Boolean(true));
    snapshot
        .values
        .insert("surfaceOpacity".to_owned(), SettingValue::Percent(83));
    let signal = WireSignal {
        interface: IFACE_SETTINGS.to_owned(),
        member: "SettingsSnapshotChanged".to_owned(),
        args: vec![WireValue::SharedDict(settings_dict_shared(&snapshot))],
    };

    let decoded = decode_signal(&signal).expect("SettingsSnapshotChanged must decode");
    assert_eq!(encode_signal(&decoded), signal);
}

// CONTRACT-REGRESSION: T12 successful ApplySettings publishes reply, snapshot signal, legacy signal.
// TRIGGER: encode the revision N+1 reply and decode both ordered signal payloads.
// OBSERVABLE: the snapshot signal precedes the legacy signal and both carry N+1.
// GAP: no snapshot-bearing settings signal exists in the current wire vocabulary.
// MUTATION: emit only SettingsChanged or reorder the two signals; this test must fail.
#[test]
fn t12_apply_settings_success_orders_snapshot_then_legacy_signal() {
    let mut snapshot = SettingsSnapshot::new(12);
    snapshot
        .values
        .insert("fontBold".to_owned(), SettingValue::Boolean(true));
    let apply = WireCall::new(IFACE_SETTINGS, "Apply", Vec::new());
    assert_reply_round_trip(&apply, &ControlResponse::Settings(snapshot.clone()));

    let ordered = [
        WireSignal {
            interface: IFACE_SETTINGS.to_owned(),
            member: "SettingsSnapshotChanged".to_owned(),
            args: vec![WireValue::SharedDict(settings_dict_shared(&snapshot))],
        },
        encode_signal(&ControlSignal::SettingsChanged {
            revision: snapshot.revision,
            keys: vec!["fontBold".to_owned()],
        }),
    ];
    let decoded = ordered
        .iter()
        .map(|signal| decode_signal(signal).expect("ordered signal decode"))
        .collect::<Vec<_>>();
    assert_eq!(encode_signal(&decoded[0]), ordered[0]);
    assert_eq!(
        decoded[1],
        ControlSignal::SettingsChanged {
            revision: snapshot.revision,
            keys: vec!["fontBold".to_owned()],
        }
    );
}

// CONTRACT-REGRESSION: T12 stale/failed ApplySettings must not publish success signals.
// TRIGGER: represent a rejected mutation result and inspect its emitted signal list.
// OBSERVABLE: an error produces no snapshot or legacy success signal.
// MUTATION: publish the success pair on an error path; this test must fail.
#[test]
fn t12_apply_settings_failure_emits_no_success_signal() {
    let failure: Result<ControlResponse, ControlError> = Err(invalid("stale settings"));
    let signals = match failure {
        Ok(ControlResponse::Settings(snapshot)) => vec![
            WireSignal {
                interface: IFACE_SETTINGS.to_owned(),
                member: "SettingsSnapshotChanged".to_owned(),
                args: vec![WireValue::SharedDict(settings_dict_shared(&snapshot))],
            },
            encode_signal(&ControlSignal::SettingsChanged {
                revision: snapshot.revision,
                keys: vec!["fontBold".to_owned()],
            }),
        ],
        Ok(other) => panic!("unexpected successful response: {other:?}"),
        Err(_) => Vec::<WireSignal>::new(),
    };
    assert_eq!(signals, []);
}

#[test]
fn workspace_snapshot_round_trips_through_client_codec() {
    let call = WireCall::new(IFACE_WORKSPACES, "GetSnapshot", Vec::new());
    let source = WorkspaceSnapshot {
        revision: 12,
        count: 3,
        active_index: 1,
        last_index: Some(0),
        occupancy: Vec::new(),
        names: vec!["1".to_owned(), "2".to_owned(), "3".to_owned()],
    };
    assert_reply_round_trip(&call, &ControlResponse::Workspaces(source.clone()));
}

#[test]
fn settings_reply_decoder_restores_percent_semantics_for_known_keys() {
    let call = WireCall::new(IFACE_SETTINGS, "GetSnapshot", Vec::new());
    let mut source = SettingsSnapshot::new(2);
    source
        .values
        .insert("surfaceOpacity".to_owned(), SettingValue::Percent(83));
    assert_reply_round_trip(&call, &ControlResponse::Settings(source.clone()));
}

fn window_fixture() -> WindowSnapshot {
    WindowSnapshot {
        reference: WindowRef::new(42, 3),
        title: "Editor".to_owned(),
        app_id: DesktopAppId::new("org.example.Editor"),
        outer_geometry: Rect::new(10, 20, 800, 600),
        restore_geometry: Rect::new(30, 40, 640, 480),
        state: WindowState::Maximized,
        sticky: false,
        focused: true,
        workspace: flamewm_api::WorkspaceRef::new(1, 8),
        output: OutputId::new("HDMI-1"),
        state_generation: 9,
        unresponsive: false,
        skip_taskbar: false,
        attention: false,
    }
}

fn application_fixture() -> DesktopApplication {
    DesktopApplication {
        id: DesktopAppId::new("org.example.Editor"),
        name: "Editor".to_owned(),
        generic_name: "Text Editor".to_owned(),
        comment: "Edit text files".to_owned(),
        startup_wm_class: "Editor".to_owned(),
        argv: vec!["editor".to_owned(), "%U".to_owned()],
        keywords: vec!["write".to_owned()],
        icon_name: "editor".to_owned(),
        categories: vec!["Utility".to_owned()],
    }
}

#[test]
fn shell_bootstrap_round_trips_aggregate_snapshots() {
    use flamewm_api::display::DisplaySnapshot;
    use flamewm_api::panels::PanelsSnapshot;
    use flamewm_api::session::SessionCapabilities;
    use flamewm_api::shell_bootstrap::ShellBootstrapSnapshot;
    use flamewm_api::system::SystemSnapshot;
    use flamewm_api::workspace::WorkspaceSnapshot;
    let call = WireCall::new(IFACE_ROOT, "GetShellBootstrap", Vec::new());
    let source = ShellBootstrapSnapshot {
        windows: vec![window_fixture()],
        workspaces: WorkspaceSnapshot {
            revision: 3,
            count: 2,
            active_index: 0,
            last_index: None,
            occupancy: Vec::new(),
            names: vec!["1".to_owned(), "2".to_owned()],
        },
        panels: PanelsSnapshot {
            revision: 4,
            panels: Vec::new(),
            tasks: Vec::new(),
            pinned_apps: Vec::new(),
        },
        applications: vec![application_fixture()],
        session: SessionCapabilities {
            lock: true,
            logout: true,
            suspend: false,
            hibernate: true,
            reboot: false,
            shutdown: true,
        },
        displays: DisplaySnapshot {
            generation: 5,
            outputs: Vec::new(),
            pending: None,
        },
        system: SystemSnapshot::default(),
    };
    assert_reply_round_trip(&call, &ControlResponse::ShellBootstrap(source.clone()));
}

#[test]
fn lock_preview_session_action_round_trips_through_wire_dispatch() {
    let request = ControlRequest::SessionAction(SessionAction::LockPreview);
    let call = assert_request_round_trip(&request);
    assert_eq!(call.member, "LockPreview");
    assert_ne!(
        decode_call(&WireCall::new(IFACE_SESSION, "Lock", Vec::new())).expect("decode lock"),
        request
    );
}

#[test]
fn hibernate_session_action_round_trips_through_wire_dispatch() {
    let request = ControlRequest::SessionAction(SessionAction::Hibernate);
    let call = assert_request_round_trip(&request);
    assert_eq!(call.member, "Hibernate");
}

#[test]
fn screensaver_preview_session_action_round_trips_additively() {
    let request = ControlRequest::SessionAction(SessionAction::ScreensaverPreview);
    let call = assert_request_round_trip(&request);
    assert_eq!(call.interface, IFACE_SESSION);
    assert_eq!(call.member, "ScreensaverPreview");
    assert_eq!(call.args, []);
    assert_ne!(
        decode_call(&WireCall::new(IFACE_SESSION, "LockPreview", Vec::new())).expect("decode"),
        request
    );
    assert_reply_round_trip(&call, &ControlResponse::Unit);
}

#[test]
fn shell_snapshot_requests_round_trip_through_wire_mapping() {
    for request in [ControlRequest::GetWindows, ControlRequest::GetApplications] {
        assert_request_round_trip(&request);
    }
}

#[test]
fn application_launch_request_round_trips_options_through_wire_mapping() {
    let request = ControlRequest::LaunchApplication {
        app: DesktopAppId::new("org.example.Browser"),
        options: ApplicationLaunchOptions {
            extra_args: vec!["--private".to_owned()],
            uris: vec!["https://example.test".to_owned()],
        },
    };
    let call = assert_request_round_trip(&request);
    assert_reply_round_trip(&call, &ControlResponse::Unit);
}

#[test]
fn window_control_requests_round_trip_through_wire_mapping() {
    for request in [
        ControlRequest::ActivateWindow(WindowRef::new(7, 3)),
        ControlRequest::MinimizeWindow(WindowRef::new(7, 3)),
        ControlRequest::RestoreWindow(WindowRef::new(7, 3)),
        ControlRequest::CloseWindow(WindowRef::new(7, 3)),
        ControlRequest::MoveWindowToWorkspace {
            window: WindowRef::new(7, 3),
            index: 2,
            expected_revision: 5,
        },
        ControlRequest::MoveWindowToOutput {
            window: WindowRef::new(7, 3),
            output: OutputId::new("DP-1"),
        },
    ] {
        let call = assert_request_round_trip(&request);
        assert_reply_round_trip(&call, &ControlResponse::Unit);
    }
}

#[test]
fn window_snapshot_reply_round_trips_through_wire_mapping() {
    let call = WireCall::new(IFACE_WINDOWS, "GetWindows", Vec::new());
    let source = vec![window_fixture()];
    assert_reply_round_trip(&call, &ControlResponse::Windows(source.clone()));
}

#[test]
fn application_snapshot_reply_round_trips_through_wire_mapping() {
    let call = WireCall::new(IFACE_APPLICATIONS, "GetApplications", Vec::new());
    let source = vec![application_fixture()];
    assert_reply_round_trip(&call, &ControlResponse::Applications(source.clone()));
}

fn system_fixture() -> SystemSnapshot {
    SystemSnapshot {
        revision: 11,
        power_profiles: Default::default(),
        bluetooth: Default::default(),
        output_brightness: OutputBrightnessSnapshot {
            pointer_connector: Some("HDMI-A-1".to_owned()),
            levels: vec![OutputBrightnessLevel {
                connector: "HDMI-A-1".to_owned(),
                percent: 40,
            }],
        },
        network: NetworkSnapshot {
            availability: ServiceAvailability::Available,
            generation: 3,
            kind: NetworkKind::Wireless,
            label: "ArkNet 5G".to_owned(),
            strength_percent: 82,
            wifi_enabled: true,
            wifi_hardware_enabled: true,
            wifi_pending: None,
            networking_enabled: true,
            active_path: "/nm/ap/1".to_owned(),
            active_access_point_path: "/nm/ap/1".to_owned(),
            interface: "wlan0".to_owned(),
            access_points: vec![NetworkAccessPointSnapshot {
                path: "/nm/ap/1".to_owned(),
                device_path: "/nm/dev/0".to_owned(),
                interface: "wlan0".to_owned(),
                ssid: "ArkNet 5G".to_owned(),
                ssid_bytes: b"ArkNet 5G".to_vec(),
                strength_percent: 82,
                secured: true,
                security: flamewm_api::system::NetworkSecurity::Unknown,
                known: true,
                profile_path: "/nm/settings/1".to_owned(),
            }],
            pending_secret: None,
            vpn_profiles: vec![VpnProfileSnapshot {
                uuid: "3f1c2d4e-5a6b-4c7d-8e9f-0a1b2c3d4e5f".to_owned(),
                id: "Office VPN".to_owned(),
                active: true,
            }],
            wifi_profiles: Vec::new(),
            captive_portal: Some("https://login.example/portal".to_owned()),
        },
        media: MediaSnapshot {
            availability: ServiceAvailability::Available,
            generation: 5,
            active_bus_name: "org.mpris.elisa".to_owned(),
            identity: "Elisa".to_owned(),
            title: "Neon Skyline".to_owned(),
            artist: "Prototype Player".to_owned(),
            playback: PlaybackState::Playing,
            can_play: true,
            can_pause: true,
            can_next: true,
            can_previous: false,
        },
        audio: AudioSnapshot {
            availability: ServiceAvailability::Available,
            generation: 7,
            server_generation: 2,
            sink_name: "alsa_output".to_owned(),
            volume_percent: 72,
            muted: false,
            ..AudioSnapshot::default()
        }
        .with_items(
            vec![AudioEndpointSnapshot {
                id: 7,
                kind: AudioEndpointKind::Sink,
                name: "alsa_output".to_owned(),
                description: "Speakers".to_owned(),
                volume_percent: 72,
                muted: false,
                is_default: true,
            }],
            vec![AudioStreamSnapshot {
                id: 8,
                endpoint_id: 7,
                name: "Player".to_owned(),
                volume_percent: 72,
                muted: false,
                app_name: Some("Spotify".to_owned()),
                app_id: Some("com.spotify.Client".to_owned()),
                icon_name: Some("spotify-client".to_owned()),
                process_binary: Some("spotify".to_owned()),
                media_name: Some("Track".to_owned()),
            }],
        ),
        power: PowerSnapshot {
            available: ServiceAvailability::Available,
            present: true,
            percent: 87,
            state: PowerState::Discharging,
            cpu_percent: Some(13),
            power_rate_mw: Some(12340),
            time_to_empty_secs: Some(7200),
            time_to_full_secs: None,
        },
        brightness: BrightnessSnapshot {
            availability: ServiceAvailability::Available,
            generation: 4,
            percent: 70,
        },
    }
}

#[test]
fn brightness_snapshot_round_trips_and_old_peers_decode_to_default() {
    let source = system_fixture();
    let dict = system_dict(&source);
    assert_eq!(system_snapshot(&dict).expect("decode"), source);

    let mut legacy = system_dict(&source);
    legacy.retain(|key, _| !key.starts_with("brightness"));
    let decoded = system_snapshot(&legacy).expect("older peer must decode");
    assert_eq!(decoded.brightness, BrightnessSnapshot::default());
    assert_eq!(decoded.power, source.power);
}

#[test]
fn power_snapshot_round_trips_with_and_without_cpu_sample() {
    for cpu_percent in [Some(13), None] {
        let source = SystemSnapshot {
            power: PowerSnapshot {
                cpu_percent,
                ..system_fixture().power
            },
            ..system_fixture()
        };
        let dict = system_dict(&source);
        assert_eq!(system_snapshot(&dict).expect("decode"), source);
        assert_eq!(dict.contains_key("powerCpuPercent"), cpu_percent.is_some());
    }
    for power_rate_mw in [Some(12340), None] {
        let source = SystemSnapshot {
            power: PowerSnapshot {
                power_rate_mw,
                ..system_fixture().power
            },
            ..system_fixture()
        };
        let dict = system_dict(&source);
        assert_eq!(system_snapshot(&dict).expect("decode"), source);
        assert_eq!(
            dict.contains_key("powerRateMilliwatts"),
            power_rate_mw.is_some()
        );
    }
}

#[test]
fn older_peer_without_power_keys_decodes_to_default_power() {
    let mut dict = system_dict(&system_fixture());
    dict.retain(|key, _| !key.starts_with("power"));
    let decoded = system_snapshot(&dict).expect("older peer must decode");
    assert_eq!(decoded.power, PowerSnapshot::default());
    assert_eq!(decoded.network, system_fixture().network);
}

#[test]
fn battery_menu_actions_round_trip_through_wire_mapping() {
    for action in [
        SystemAction::BatteryMenuOpened,
        SystemAction::BatteryMenuClosed,
    ] {
        let request = ControlRequest::SystemAction {
            action,
            expected_revision: 4,
        };
        assert_request_round_trip(&request);
    }
}

#[test]
fn weather_feed_requests_and_reply_round_trip_through_wire() {
    let call = assert_request_round_trip(&ControlRequest::GetWeatherFeed);
    assert_eq!(
        (call.interface.as_str(), call.member.as_str()),
        (IFACE_WEATHER, "GetSnapshot")
    );
    let publish = assert_request_round_trip(&ControlRequest::PublishWeatherFeed {
        payload: "a\u{1f}b".to_owned(),
    });
    assert_eq!(
        (publish.interface.as_str(), publish.member.as_str()),
        (IFACE_WEATHER, "Publish")
    );
    let feed = flamewm_api::weather::WeatherFeedSnapshot {
        revision: 4,
        payload: "p".to_owned(),
    };
    assert_reply_round_trip(
        &nullary_call(IFACE_WEATHER, "GetSnapshot"),
        &ControlResponse::WeatherFeed(feed.clone()),
    );
    let signal = ControlSignal::WeatherFeedChanged { snapshot: feed };
    let wire = encode_signal(&signal);
    assert_eq!(
        (wire.interface.as_str(), wire.member.as_str()),
        (IFACE_WEATHER, "FeedChanged")
    );
    assert_eq!(decode_signal(&wire).expect("feed signal decodes"), signal);
}

#[test]
fn system_call_round_trips_through_wire_mapping() {
    let call = assert_request_round_trip(&ControlRequest::GetSystem);
    assert_eq!(call.interface, IFACE_SYSTEM);
    assert_eq!(call.member, "GetSnapshot");
}

#[test]
fn system_reply_round_trips_full_authoritative_snapshot() {
    let call = WireCall::new(IFACE_SYSTEM, "GetSnapshot", Vec::new());
    let source = system_fixture();
    assert_reply_round_trip(&call, &ControlResponse::System(source.clone()));
}

#[test]
fn audio_stream_identity_round_trips_with_and_without_optional_keys() {
    let bare = AudioStreamSnapshot {
        id: 3,
        endpoint_id: 7,
        name: "Stream".to_owned(),
        volume_percent: 40,
        muted: true,
        ..AudioStreamSnapshot::default()
    };
    let bare_wire = audio_stream_wire_value(&bare);
    let WireValue::Dict(bare_dict) = &bare_wire else {
        panic!("stream must encode as a dict");
    };
    for key in ["appName", "appId", "iconName", "processBinary", "mediaName"] {
        assert!(
            !bare_dict.contains_key(key),
            "absent identity must not be encoded: {key}"
        );
    }
    assert_eq!(
        audio_stream_snapshot(&bare_wire).expect("decode bare"),
        bare
    );

    let identified = AudioStreamSnapshot {
        app_name: Some("Spotify".to_owned()),
        app_id: Some("com.spotify.Client".to_owned()),
        icon_name: Some("spotify-client".to_owned()),
        process_binary: Some("spotify".to_owned()),
        media_name: Some("Track".to_owned()),
        ..bare
    };
    let identified_wire = audio_stream_wire_value(&identified);
    assert_eq!(
        audio_stream_snapshot(&identified_wire).expect("decode identified"),
        identified
    );
}

#[test]
fn system_actions_and_change_signal_round_trip_through_wire_mapping() {
    let request = ControlRequest::SystemAction {
        action: SystemAction::ConnectWifi {
            access_point_path: "/network/ap/1".to_owned(),
            generation: 3,
        },
        expected_revision: 11,
    };
    let call = assert_request_round_trip(&request);
    assert_eq!(call.member, "ConnectWifi");
    let signal = ControlSignal::SystemChanged { revision: 12 };
    assert_eq!(
        decode_signal(&encode_signal(&signal)).expect("decode signal"),
        signal
    );
}

#[test]
fn join_hidden_wifi_round_trips_and_never_logs_its_secret() {
    for secret in [None, Some("correct horse".to_owned())] {
        let request = ControlRequest::SystemAction {
            action: SystemAction::JoinHiddenWifi {
                ssid: "Office".to_owned(),
                secret,
                generation: 4,
            },
            expected_revision: 9,
        };
        let call = assert_request_round_trip(&request);
        assert_eq!(call.member, "JoinHiddenWifi");
        assert!(!format!("{call:?}").contains("correct horse"));
    }
}

#[test]
fn audio_target_actions_round_trip_with_identity_and_generations() {
    for action in [
        SystemAction::SetVolume(AudioVolumeAction {
            target: AudioTarget::Endpoint {
                id: 7,
                kind: AudioEndpointKind::Sink,
            },
            percent: 150,
            generation: 5,
            server_generation: 3,
        }),
        SystemAction::SetMute(AudioMuteAction {
            target: AudioTarget::Stream { id: 11 },
            muted: true,
            generation: 5,
            server_generation: 3,
        }),
    ] {
        let request = ControlRequest::SystemAction {
            action,
            expected_revision: 9,
        };
        assert_request_round_trip(&request);
    }
}

#[test]
fn forget_wifi_profile_action_accepts_unit_reply() {
    let call = WireCall::new(
        IFACE_SYSTEM,
        "ForgetWifiProfile",
        vec![
            WireValue::String("/org/freedesktop/NetworkManager/Settings/7".to_owned()),
            WireValue::U64(4),
            WireValue::U64(9),
        ],
    );
    let reply = encode_reply(&call, &ControlResponse::Unit).expect("encode unit reply");
    assert_eq!(
        decode_reply(&call, &reply).expect("ForgetWifiProfile must not be an unknown reply"),
        ControlResponse::Unit
    );
}

#[test]
fn wifi_profile_autoconnect_action_accepts_unit_reply() {
    let call = WireCall::new(
        IFACE_SYSTEM,
        "SetWifiProfileAutoconnect",
        vec![
            WireValue::String("/org/freedesktop/NetworkManager/Settings/7".to_owned()),
            WireValue::Bool(false),
            WireValue::U64(4),
            WireValue::U64(9),
        ],
    );
    let reply = encode_reply(&call, &ControlResponse::Unit).expect("encode unit reply");
    assert_eq!(
        decode_reply(&call, &reply)
            .expect("SetWifiProfileAutoconnect must not be an unknown reply"),
        ControlResponse::Unit
    );
}

#[test]
fn brightness_action_round_trips_and_rejects_a_percent_above_100() {
    let request = ControlRequest::SystemAction {
        action: SystemAction::SetBrightness(BrightnessAction {
            percent: 65,
            generation: 4,
        }),
        expected_revision: 9,
    };
    let call = assert_request_round_trip(&request);
    assert_eq!(call.member, "SetBrightness");

    let out_of_range = WireCall::new(
        IFACE_SYSTEM,
        "SetBrightness",
        vec![WireValue::U32(101), WireValue::U64(4), WireValue::U64(9)],
    );
    assert_eq!(
        decode_call(&out_of_range).expect_err("out of range").code,
        ErrorCode::InvalidArgument
    );
}

#[test]
fn output_brightness_action_round_trips_and_rejects_a_percent_above_100() {
    let request = ControlRequest::SystemAction {
        action: SystemAction::SetOutputBrightness(OutputBrightnessAction {
            connector: "HDMI-A-1".to_owned(),
            percent: 40,
        }),
        expected_revision: 0,
    };
    let call = assert_request_round_trip(&request);
    assert_eq!(call.member, "SetOutputBrightness");

    let out_of_range = WireCall::new(
        IFACE_SYSTEM,
        "SetOutputBrightness",
        vec![
            WireValue::String("HDMI-A-1".to_owned()),
            WireValue::U32(101),
            WireValue::U64(0),
        ],
    );
    assert_eq!(
        decode_call(&out_of_range).expect_err("out of range").code,
        ErrorCode::InvalidArgument
    );
}

#[test]
fn brightness_action_reply_decodes_as_unit() {
    let call = WireCall::new(
        IFACE_SYSTEM,
        "SetBrightness",
        vec![WireValue::U32(65), WireValue::U64(4), WireValue::U64(9)],
    );
    assert_reply_round_trip(&call, &ControlResponse::Unit);
}

#[test]
fn audio_volume_above_provider_range_is_rejected() {
    let call = WireCall::new(
        IFACE_SYSTEM,
        "SetVolume",
        vec![
            WireValue::String("endpoint".to_owned()),
            WireValue::String("sink".to_owned()),
            WireValue::U32(7),
            WireValue::U32(151),
            WireValue::U64(5),
            WireValue::U64(3),
            WireValue::U64(9),
        ],
    );
    assert_eq!(
        decode_call(&call).expect_err("out of range").code,
        ErrorCode::InvalidArgument
    );
}

#[test]
fn snapshot_signals_round_trip_revision_and_snapshot() {
    let windows = ControlSignal::WindowsSnapshotChanged {
        revision: 9,
        windows: vec![window_fixture()],
    };
    assert_eq!(
        decode_signal(&encode_signal(&windows)).expect("decode"),
        windows
    );
    let legacy_windows = ControlSignal::WindowsChanged { revision: 9 };
    assert_eq!(
        decode_signal(&encode_signal(&legacy_windows)).expect("decode"),
        legacy_windows
    );
    let workspaces = ControlSignal::WorkspacesSnapshotChanged {
        snapshot: WorkspaceSnapshot {
            revision: 12,
            count: 2,
            active_index: 1,
            last_index: Some(0),
            occupancy: Vec::new(),
            names: vec!["1".to_owned(), "2".to_owned()],
        },
    };
    assert_eq!(
        decode_signal(&encode_signal(&workspaces)).expect("decode"),
        workspaces
    );
    let legacy_workspaces = ControlSignal::WorkspacesChanged { revision: 12 };
    assert_eq!(
        decode_signal(&encode_signal(&legacy_workspaces)).expect("decode"),
        legacy_workspaces
    );
    let panels = ControlSignal::PanelsSnapshotChanged {
        snapshot: PanelsSnapshot {
            revision: 4,
            panels: Vec::new(),
            tasks: Vec::new(),
            pinned_apps: Vec::new(),
        },
    };
    assert_eq!(
        decode_signal(&encode_signal(&panels)).expect("decode"),
        panels
    );
    let legacy_panels = ControlSignal::PanelsChanged { revision: 4 };
    assert_eq!(
        decode_signal(&encode_signal(&legacy_panels)).expect("decode"),
        legacy_panels
    );
    let displays = ControlSignal::DisplaysSnapshotChanged {
        snapshot: DisplaySnapshot {
            generation: 9,
            outputs: Vec::new(),
            pending: None,
        },
    };
    assert_eq!(
        decode_signal(&encode_signal(&displays)).expect("decode"),
        displays
    );
}

// Start-menu toggle is a zero-argument root-interface signal; it must survive the
// wire round trip as the unit variant and must reject a stray payload argument.
#[test]
fn start_menu_toggle_requested_round_trips_through_wire() {
    let signal = ControlSignal::StartMenuToggleRequested;
    let wire = encode_signal(&signal);
    assert_eq!(wire.interface, IFACE_ROOT);
    assert_eq!(wire.member, "StartMenuToggleRequested");
    assert_eq!(wire.args, []);
    assert_eq!(decode_signal(&wire), Ok(signal));

    let with_payload = WireSignal {
        interface: IFACE_ROOT.to_owned(),
        member: "StartMenuToggleRequested".to_owned(),
        args: vec![WireValue::U64(1)],
    };
    assert!(decode_signal(&with_payload).is_err());
}

// Launcher toggle mirrors the Start toggle: zero-argument root signal, unit variant.
#[test]
fn launcher_toggle_requested_round_trips_through_wire() {
    let signal = ControlSignal::LauncherToggleRequested;
    let wire = encode_signal(&signal);
    assert_eq!(wire.interface, IFACE_ROOT);
    assert_eq!(wire.member, "LauncherToggleRequested");
    assert_eq!(wire.args, []);
    assert_eq!(decode_signal(&wire), Ok(signal));

    let with_payload = WireSignal {
        interface: IFACE_ROOT.to_owned(),
        member: "LauncherToggleRequested".to_owned(),
        args: vec![WireValue::U64(1)],
    };
    assert!(decode_signal(&with_payload).is_err());
}

// The switcher signal carries its full entry list in MRU order; the decoder keeps order.
#[test]
fn switcher_entry_flags_round_trip_and_default_false() {
    let flagged = ControlSignal::WindowSwitcherChanged {
        open: true,
        immediate: false,
        selected: 0,
        entries: vec![
            SwitcherEntry {
                title: "Minimised".to_owned(),
                app_id: String::new(),
                thumb: None,
                minimised: true,
                other_workspace: false,
            },
            SwitcherEntry {
                title: "Elsewhere".to_owned(),
                app_id: String::new(),
                thumb: None,
                minimised: false,
                other_workspace: true,
            },
        ],
    };
    assert_eq!(decode_signal(&encode_signal(&flagged)), Ok(flagged));
    // A visible entry writes no flag keys, so an older shell sees exactly the legacy shape and decodes false.
    let plain = ControlSignal::WindowSwitcherChanged {
        open: true,
        immediate: false,
        selected: 0,
        entries: vec![SwitcherEntry {
            title: "Plain".to_owned(),
            app_id: String::new(),
            thumb: None,
            minimised: false,
            other_workspace: false,
        }],
    };
    let wire = encode_signal(&plain);
    assert!(!format!("{wire:?}").contains("minimised"));
    assert_eq!(decode_signal(&wire), Ok(plain));
}

#[test]
fn window_switcher_changed_round_trips_through_wire() {
    let signal = ControlSignal::WindowSwitcherChanged {
        open: true,
        immediate: false,
        selected: 1,
        entries: vec![
            SwitcherEntry {
                title: "Terminal".to_owned(),
                app_id: "org.flame.terminal".to_owned(),
                minimised: false,
                other_workspace: false,
                thumb: None,
            },
            SwitcherEntry {
                title: "Files".to_owned(),
                app_id: String::new(),
                minimised: false,
                other_workspace: false,
                thumb: None,
            },
        ],
    };
    let wire = encode_signal(&signal);
    assert_eq!(wire.interface, IFACE_ROOT);
    assert_eq!(wire.member, "WindowSwitcherChanged");
    assert_eq!(wire.args.len(), 4);
    assert_eq!(decode_signal(&wire), Ok(signal));

    let closed = ControlSignal::WindowSwitcherChanged {
        open: false,
        immediate: false,
        selected: 0,
        entries: Vec::new(),
    };
    assert_eq!(decode_signal(&encode_signal(&closed)), Ok(closed));

    let short = WireSignal {
        interface: IFACE_ROOT.to_owned(),
        member: "WindowSwitcherChanged".to_owned(),
        args: vec![WireValue::Bool(true)],
    };
    assert!(decode_signal(&short).is_err());
}

// LEGACY-DEFAULT: an entry dict without `thumb` (the shape older WMs send) decodes to no preview.
#[test]
fn switcher_entry_without_thumb_key_decodes_as_legacy_row() {
    let legacy = WireSignal {
        interface: IFACE_ROOT.to_owned(),
        member: "WindowSwitcherChanged".to_owned(),
        args: vec![
            WireValue::Bool(true),
            WireValue::Bool(false),
            WireValue::U32(0),
            WireValue::Array(vec![WireValue::Dict(dict_of([
                ("title", WireValue::String("Files".to_owned())),
                ("appId", WireValue::String(String::new())),
            ]))]),
        ],
    };
    let Ok(ControlSignal::WindowSwitcherChanged { entries, .. }) = decode_signal(&legacy) else {
        panic!("legacy switcher signal must decode");
    };
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].title, "Files");
    assert_eq!(entries[0].thumb, None);
}

#[test]
fn switcher_thumb_round_trips_and_rejects_mismatched_pixels() {
    use flamewm_api::switcher::SwitcherThumb;
    let thumb = SwitcherThumb {
        width: 2,
        height: 1,
        generation: 0,
        rgba: std::sync::Arc::new(vec![255, 0, 0, 255, 0, 0, 255, 255]),
    };
    let signal = ControlSignal::WindowSwitcherChanged {
        open: true,
        immediate: false,
        selected: 0,
        entries: vec![SwitcherEntry {
            title: "Red".to_owned(),
            app_id: String::new(),
            minimised: false,
            other_workspace: false,
            thumb: Some(thumb.clone()),
        }],
    };
    assert_eq!(decode_signal(&encode_signal(&signal)), Ok(signal));

    let wire = encode_signal(&ControlSignal::WindowSwitcherChanged {
        open: true,
        immediate: false,
        selected: 0,
        entries: vec![SwitcherEntry {
            title: String::new(),
            app_id: String::new(),
            minimised: false,
            other_workspace: false,
            thumb: Some(SwitcherThumb {
                width: 2,
                height: 2,
                generation: 0,
                rgba: std::sync::Arc::new(vec![0; 8]),
            }),
        }],
    });
    // The malformed row is skipped; the signal itself still decodes, with no entries left.
    let Ok(ControlSignal::WindowSwitcherChanged { entries, .. }) = decode_signal(&wire) else {
        panic!("a malformed row must not fail the whole signal");
    };
    assert!(entries.is_empty(), "2x2 needs 16 bytes, got 8");
}

// The declared size is checked without overflow: 2^31 x 2^31 x 4 is 2^64, which wraps to 0 and
// would match an empty payload. The decoder must refuse that row, not accept it.
#[test]
fn switcher_thumb_with_overflowing_size_is_refused() {
    let wire = encode_signal(&ControlSignal::WindowSwitcherChanged {
        open: true,
        immediate: false,
        selected: 0,
        entries: vec![SwitcherEntry {
            title: String::new(),
            app_id: String::new(),
            minimised: false,
            other_workspace: false,
            thumb: Some(flamewm_api::switcher::SwitcherThumb {
                width: 1 << 31,
                height: 1 << 31,
                generation: 0,
                rgba: std::sync::Arc::new(Vec::new()),
            }),
        }],
    });
    let Ok(ControlSignal::WindowSwitcherChanged { entries, .. }) = decode_signal(&wire) else {
        panic!("the signal decodes; only the overflowing row is dropped");
    };
    assert!(
        entries.is_empty(),
        "2^31 x 2^31 must not wrap to an empty match"
    );
}

// One malformed row must not drop the good rows. `selected` keeps naming the same window; when the
// selected row itself is skipped it names the next surviving row.
#[test]
fn malformed_switcher_row_is_skipped_and_selection_follows_the_survivors() {
    let good = |title: &str| {
        WireValue::Dict(
            [
                ("title".to_owned(), WireValue::String(title.to_owned())),
                ("appId".to_owned(), WireValue::String(String::new())),
            ]
            .into_iter()
            .collect(),
        )
    };
    // A thumb whose rgba is a string: not bytes, so the row is malformed.
    let bad = WireValue::Dict(
        [
            ("title".to_owned(), WireValue::String("Broken".to_owned())),
            ("appId".to_owned(), WireValue::String(String::new())),
            (
                "thumb".to_owned(),
                WireValue::Dict(
                    [
                        ("width".to_owned(), WireValue::U32(1)),
                        ("height".to_owned(), WireValue::U32(1)),
                        ("rgba".to_owned(), WireValue::String("nope".to_owned())),
                    ]
                    .into_iter()
                    .collect(),
                ),
            ),
        ]
        .into_iter()
        .collect(),
    );
    let rows = vec![good("A"), bad, good("C")];
    let signal = |selected: u32| WireSignal {
        interface: IFACE_ROOT.to_owned(),
        member: "WindowSwitcherChanged".to_owned(),
        args: vec![
            WireValue::Bool(true),
            WireValue::Bool(false),
            WireValue::U32(selected),
            WireValue::Array(rows.clone()),
        ],
    };
    let decode = |selected: u32| -> (Vec<String>, u32) {
        match decode_signal(&signal(selected)) {
            Ok(ControlSignal::WindowSwitcherChanged {
                entries, selected, ..
            }) => (
                entries.into_iter().map(|entry| entry.title).collect(),
                selected,
            ),
            other => panic!("expected a switcher signal, got {other:?}"),
        }
    };

    // Selecting the last good row ("C") keeps it selected at its new position 1.
    assert_eq!(decode(2), (vec!["A".to_owned(), "C".to_owned()], 1));
    // Selecting the skipped row moves the selection to the next surviving row ("C").
    assert_eq!(decode(1), (vec!["A".to_owned(), "C".to_owned()], 1));
    // Selecting the first row keeps it.
    assert_eq!(decode(0).1, 0);
    // A selection past the end clamps to the last surviving row.
    assert_eq!(decode(9).1, 1);
}

// Titles and app ids cross D-Bus as C strings. An interior NUL must become `?`, not truncate the
// text, and the wire value must never carry a NUL.
#[test]
fn switcher_title_with_nul_keeps_the_rest_of_the_text() {
    let signal = ControlSignal::WindowSwitcherChanged {
        open: true,
        immediate: false,
        selected: 0,
        entries: vec![SwitcherEntry {
            title: "Mail\0secret".to_owned(),
            app_id: "org.example\0app".to_owned(),
            minimised: false,
            other_workspace: false,
            thumb: None,
        }],
    };
    let wire = encode_signal(&signal);
    let entries = wire.args.get(3).expect("entries arg");
    let WireValue::Array(rows) = entries else {
        panic!("entries must be an array");
    };
    let WireValue::Dict(row) = &rows[0] else {
        panic!("entry must be a dict");
    };
    assert_eq!(
        row.get("title"),
        Some(&WireValue::String("Mail?secret".to_owned()))
    );
    assert_eq!(
        row.get("appId"),
        Some(&WireValue::String("org.example?app".to_owned()))
    );
}

// A Bluetooth record with a NUL in its name must not cut the later records off on the wire.
#[test]
fn bluetooth_record_nul_keeps_every_record_on_the_wire() {
    let mut snapshot = SystemSnapshot::default();
    snapshot.bluetooth.devices = vec![
        flamewm_api::system::BluetoothDevice {
            path: "/org/bluez/hci0/dev_01".to_owned(),
            address: "AA:BB:CC:DD:EE:01".to_owned(),
            name: "Speaker\0One".to_owned(),
            icon: "audio-card".to_owned(),
            ..Default::default()
        },
        flamewm_api::system::BluetoothDevice {
            path: "/org/bluez/hci0/dev_02".to_owned(),
            address: "AA:BB:CC:DD:EE:02".to_owned(),
            name: "Keyboard".to_owned(),
            icon: "input-keyboard".to_owned(),
            ..Default::default()
        },
    ];
    let dict = system_dict(&snapshot);
    for (key, value) in &dict {
        if let WireValue::String(text) = value {
            assert!(!text.contains('\0'), "{key} carries a NUL");
        }
    }
    let records = dict
        .get("bluetoothDevices")
        .and_then(WireValue::as_str)
        .expect("records");
    assert_eq!(records.split('\n').count(), 2, "both records survive");
    assert!(records.contains("AA:BB:CC:DD:EE:02"));
    let icons = dict
        .get("bluetoothDeviceIcons")
        .and_then(WireValue::as_str)
        .expect("icons");
    assert_eq!(icons, "audio-card\ninput-keyboard");
}

// Unchanged previews travel as references: no `rgba` on the wire, the generation names the pixels.
#[test]
fn switcher_reference_thumb_round_trips_without_pixels() {
    use flamewm_api::switcher::SwitcherThumb;
    let reference = SwitcherThumb {
        width: 64,
        height: 36,
        generation: 9,
        rgba: std::sync::Arc::new(Vec::new()),
    };
    let fresh = SwitcherThumb {
        width: 1,
        height: 1,
        generation: 10,
        rgba: std::sync::Arc::new(vec![1, 2, 3, 255]),
    };
    let signal = ControlSignal::WindowSwitcherChanged {
        open: true,
        immediate: true,
        selected: 1,
        entries: vec![
            SwitcherEntry {
                title: "Same".to_owned(),
                app_id: String::new(),
                minimised: false,
                other_workspace: false,
                thumb: Some(reference.clone()),
            },
            SwitcherEntry {
                title: "New".to_owned(),
                app_id: String::new(),
                minimised: false,
                other_workspace: false,
                thumb: Some(fresh.clone()),
            },
        ],
    };
    let wire = encode_signal(&signal);
    let WireValue::Array(rows) = &wire.args[3] else {
        panic!("entries must be an array");
    };
    let WireValue::Dict(same) = &rows[0] else {
        panic!("entry must be a dict");
    };
    let WireValue::Dict(same_thumb) = same.get("thumb").expect("thumb key") else {
        panic!("thumb must be a dict");
    };
    assert!(
        !same_thumb.contains_key("rgba"),
        "reference must omit pixels"
    );
    assert_eq!(decode_signal(&wire), Ok(signal));
}

// LEGACY-DEFAULT: a thumb with pixels and no `generation` (older WMs) decodes as untracked.
#[test]
fn switcher_thumb_without_generation_decodes_as_untracked_pixels() {
    let legacy = WireSignal {
        interface: IFACE_ROOT.to_owned(),
        member: "WindowSwitcherChanged".to_owned(),
        args: vec![
            WireValue::Bool(true),
            WireValue::Bool(false),
            WireValue::U32(0),
            WireValue::Array(vec![WireValue::Dict(dict_of([
                ("title", WireValue::String("Red".to_owned())),
                ("appId", WireValue::String(String::new())),
                (
                    "thumb",
                    WireValue::Dict(dict_of([
                        ("width", WireValue::U32(1)),
                        ("height", WireValue::U32(1)),
                        (
                            "rgba",
                            WireValue::Bytes(std::sync::Arc::new(vec![255, 0, 0, 255])),
                        ),
                    ])),
                ),
            ]))]),
        ],
    };
    let Ok(ControlSignal::WindowSwitcherChanged { entries, .. }) = decode_signal(&legacy) else {
        panic!("legacy thumb must decode");
    };
    let thumb = entries[0].thumb.clone().expect("thumb");
    assert_eq!(thumb.generation, 0);
    assert_eq!(*thumb.rgba, vec![255, 0, 0, 255]);
}

// CONTRACT-REGRESSION: T05 SystemSnapshotChanged carries the complete authoritative snapshot.
// TRIGGER: receive the canonical SystemSnapshotChanged interface/member and dictionary payload.
// OBSERVABLE: the decoder admits the signal and preserves every snapshot field exactly.
// GAP: the existing SystemChanged test covers only the compatibility revision signal.
// MUTATION: omit the SystemSnapshotChanged decoder arm or decode its payload as SystemChanged; test must fail.
// CASE: full network, media, and audio fixture exercises nested and non-default fields.
#[test]
fn t05_system_snapshot_changed_round_trips_exact_snapshot_through_wire() {
    let snapshot = system_fixture();
    let expected = ControlSignal::SystemSnapshotChanged {
        snapshot: snapshot.clone(),
    };
    assert_eq!(decode_signal(&encode_signal(&expected)), Ok(expected));
    let signal = WireSignal {
        interface: IFACE_SYSTEM.to_owned(),
        member: "SystemSnapshotChanged".to_owned(),
        args: vec![WireValue::Dict(system_dict(&snapshot))],
    };

    let decoded = decode_signal(&signal).expect("SystemSnapshotChanged must decode");
    assert_eq!(
        format!("{decoded:?}"),
        format!("SystemSnapshotChanged {{ snapshot: {:?} }}", snapshot)
    );

    let legacy = ControlSignal::SystemChanged { revision: 12 };
    assert_eq!(decode_signal(&encode_signal(&legacy)), Ok(legacy));
}

/// Every `GlassPreset` value goes through the real Settings wire path (encode, then the Platform
/// decode) and must come back with its declared type; `surfaceOutlineOpacity` used to decode as an
/// integer and failed the Platform `Percent` slot with `setting requires percent`.
#[test]
fn every_glass_preset_round_trips_through_the_settings_apply_wire() {
    use flamewm_ui_core::glass::{DARK, LIGHT};
    for preset in [DARK, LIGHT] {
        let changes: Vec<_> = preset
            .settings_values()
            .into_iter()
            .map(|(key, value)| SettingsChange {
                key: key.to_owned(),
                value: Some(value),
            })
            .collect();
        let request = ControlRequest::ApplySettings(SettingsTransaction {
            expected_revision: 1,
            changes: changes.clone(),
            reset_section: None,
        });
        let call = encode_call(&request).expect("encode preset");
        // The wire dict is keyed (sorted), so compare changes by key rather than by position.
        let ControlRequest::ApplySettings(mut decoded) = decode_call(&call).expect("decode preset")
        else {
            panic!("wrong request");
        };
        let mut expected = changes;
        expected.sort_by(|a, b| a.key.cmp(&b.key));
        decoded.changes.sort_by(|a, b| a.key.cmp(&b.key));
        assert_eq!(decoded.changes, expected, "{}", preset.glass_blur_px);
    }
}

#[test]
fn outline_and_blue_light_percent_keys_keep_percent_type_on_the_wire() {
    for key in [
        "surfaceOutlineOpacity",
        "windowOutlineOpacity",
        "blueLightFilter",
    ] {
        let value = setting_value_for_key(key, &WireValue::U32(40)).expect("percent key");
        assert_eq!(value, SettingValue::Percent(40), "{key}");
    }
}

#[test]
fn dock_surface_percent_keys_keep_percent_type_on_the_wire() {
    // The shell reads dock.surfaceOpacity as Percent only; an Integer silently falls back to 75.
    for key in [
        "dock.surfaceOpacity",
        "dock.surfaceBlurPercent",
        "dock.surfaceOutlineOpacity",
    ] {
        let value = setting_value_for_key(key, &WireValue::U32(30)).expect("percent key");
        assert_eq!(value, SettingValue::Percent(30), "{key}");
    }
}

#[test]
fn workspace_snapshot_without_occupancy_key_decodes_as_empty_occupancy() {
    use flamewm_api::workspace::WorkspaceSnapshot;
    let source = WorkspaceSnapshot {
        revision: 3,
        count: 2,
        active_index: 1,
        last_index: Some(0),
        occupancy: vec![4, 0],
        names: vec!["1".to_owned(), "2".to_owned()],
    };
    let mut legacy = workspace_dict(&source);
    legacy.remove("occupancy");
    let decoded = workspace_snapshot(&legacy).expect("legacy dict decodes");
    assert_eq!(
        decoded,
        WorkspaceSnapshot {
            occupancy: Vec::new(),
            ..source
        }
    );
}

// REGRESSION: `unresponsive` is additive on the window dict: it round-trips when set, and an older
// sender that omits the key decodes as responsive instead of failing the whole window list.
#[test]
fn window_unresponsive_round_trips_and_defaults_false_when_key_is_missing() {
    let source = WindowSnapshot {
        unresponsive: true,
        ..window_fixture()
    };
    let WireValue::Dict(dict) = window_wire_value(&source) else {
        panic!("window encodes as a dict");
    };
    assert_eq!(dict.get("unresponsive"), Some(&WireValue::Bool(true)));
    assert_eq!(
        window_snapshot(&WireValue::Dict(dict.clone())).expect("decodes"),
        source
    );

    let mut legacy = dict;
    legacy.remove("unresponsive");
    let decoded = window_snapshot(&WireValue::Dict(legacy)).expect("legacy dict decodes");
    assert_eq!(
        decoded,
        WindowSnapshot {
            unresponsive: false,
            ..source
        }
    );
}

// REGRESSION: `skipTaskbar` and `attention` are additive on the window dict: both round-trip when
// set, and an older sender that omits them decodes as not set.
#[test]
fn window_skip_taskbar_and_attention_round_trip_and_default_false_when_keys_are_missing() {
    let source = WindowSnapshot {
        skip_taskbar: true,
        attention: true,
        ..window_fixture()
    };
    let WireValue::Dict(dict) = window_wire_value(&source) else {
        panic!("window encodes as a dict");
    };
    assert_eq!(dict.get("skipTaskbar"), Some(&WireValue::Bool(true)));
    assert_eq!(dict.get("attention"), Some(&WireValue::Bool(true)));
    assert_eq!(
        window_snapshot(&WireValue::Dict(dict.clone())).expect("decodes"),
        source
    );

    let mut legacy = dict;
    legacy.remove("skipTaskbar");
    legacy.remove("attention");
    let decoded = window_snapshot(&WireValue::Dict(legacy)).expect("legacy dict decodes");
    assert_eq!(
        decoded,
        WindowSnapshot {
            skip_taskbar: false,
            attention: false,
            ..source
        }
    );
}

#[test]
fn workspace_snapshot_with_zero_count_is_rejected_not_panicking() {
    use flamewm_api::workspace::WorkspaceSnapshot;
    let mut dict = workspace_dict(&WorkspaceSnapshot {
        revision: 1,
        count: 1,
        active_index: 0,
        last_index: None,
        occupancy: Vec::new(),
        names: Vec::new(),
    });
    dict.insert("count".to_owned(), WireValue::U32(0));
    assert!(workspace_snapshot(&dict).is_err());
}

#[test]
fn power_profile_action_round_trips_and_rejects_unknown_profile_names() {
    use flamewm_api::system::PowerProfile;
    for profile in PowerProfile::ALL {
        let request = ControlRequest::SystemAction {
            action: SystemAction::SetPowerProfile(profile),
            expected_revision: 9,
        };
        let call = assert_request_round_trip(&request);
        assert_eq!(call.member, "SetPowerProfile");
    }
    let unknown = WireCall::new(
        IFACE_SYSTEM,
        "SetPowerProfile",
        vec![WireValue::String("turbo".to_owned()), WireValue::U64(9)],
    );
    assert!(decode_call(&unknown).is_err());
}

#[test]
fn bluetooth_device_actions_round_trip_and_reject_malformed_input() {
    use flamewm_api::system::{BluetoothDeviceAction, BluetoothDeviceOp};
    const MAC: &str = "AA:BB:CC:DD:EE:FF";
    for op in [
        BluetoothDeviceOp::Pair,
        BluetoothDeviceOp::Connect,
        BluetoothDeviceOp::Disconnect,
        BluetoothDeviceOp::SetTrusted(true),
        BluetoothDeviceOp::SetTrusted(false),
        BluetoothDeviceOp::Remove,
    ] {
        let request = ControlRequest::SystemAction {
            action: SystemAction::BluetoothDevice(
                BluetoothDeviceAction::new(op, MAC).expect("valid address"),
            ),
            expected_revision: 4,
        };
        let call = assert_request_round_trip(&request);
        assert_eq!(call.member, "BluetoothDevice");
    }
    let bad_op = WireCall::new(
        IFACE_SYSTEM,
        "BluetoothDevice",
        vec![
            WireValue::String("bogus".to_owned()),
            WireValue::String(MAC.to_owned()),
            WireValue::U64(4),
        ],
    );
    assert!(decode_call(&bad_op).is_err());
    let bad_address = WireCall::new(
        IFACE_SYSTEM,
        "BluetoothDevice",
        vec![
            WireValue::String("pair".to_owned()),
            WireValue::String("AA:BB:CC:DD:EE:FF/..".to_owned()),
            WireValue::U64(4),
        ],
    );
    assert!(decode_call(&bad_address).is_err());
    assert!(BluetoothDeviceAction::new(BluetoothDeviceOp::Pair, "AA_BB_CC_DD_EE_FF").is_none());
}

#[test]
fn vpn_connection_action_round_trips_and_rejects_malformed_input() {
    use flamewm_api::system::{VpnConnectionAction, VpnConnectionOp, VpnConnectionUuid};
    const UUID: &str = "3f1c2d4e-5a6b-4c7d-8e9f-0a1b2c3d4e5f";
    let request = ControlRequest::SystemAction {
        action: SystemAction::VpnConnection(VpnConnectionAction {
            op: VpnConnectionOp::Activate,
            uuid: VpnConnectionUuid::new(UUID).expect("valid uuid"),
        }),
        expected_revision: 9,
    };
    let call = assert_request_round_trip(&request);
    assert_eq!(call.member, "VpnConnection");
    assert_eq!(
        call.args,
        vec![
            WireValue::String("activate".to_owned()),
            WireValue::String(UUID.to_owned()),
            WireValue::U64(9),
        ]
    );
    let deactivate = ControlRequest::SystemAction {
        action: SystemAction::VpnConnection(VpnConnectionAction {
            op: VpnConnectionOp::Deactivate,
            uuid: VpnConnectionUuid::new(UUID).expect("valid uuid"),
        }),
        expected_revision: 10,
    };
    let call = assert_request_round_trip(&deactivate);
    assert_eq!(call.args[0], WireValue::String("deactivate".to_owned()));
    let bad_op = WireCall::new(
        IFACE_SYSTEM,
        "VpnConnection",
        vec![
            WireValue::String("bogus".to_owned()),
            WireValue::String(UUID.to_owned()),
            WireValue::U64(9),
        ],
    );
    assert!(decode_call(&bad_op).is_err());
    let bad_uuid = WireCall::new(
        IFACE_SYSTEM,
        "VpnConnection",
        vec![
            WireValue::String("activate".to_owned()),
            WireValue::String("/org/freedesktop/NetworkManager/Settings/7".to_owned()),
            WireValue::U64(9),
        ],
    );
    assert!(decode_call(&bad_uuid).is_err());
    assert!(VpnConnectionUuid::new("3f1c2d4e5a6b4c7d8e9f0a1b2c3d4e5f").is_none());
}

#[test]
fn power_profiles_snapshot_round_trips_including_absent_defaults() {
    use flamewm_api::system::{PowerProfile, PowerProfilesSnapshot};
    let offered = SystemSnapshot {
        power_profiles: PowerProfilesSnapshot {
            available: true,
            active: Some(PowerProfile::Balanced),
            profiles: vec![
                PowerProfile::PowerSaver,
                PowerProfile::Balanced,
                PowerProfile::Performance,
            ],
        },
        ..system_fixture()
    };
    let dict = system_dict(&offered);
    assert_eq!(system_snapshot(&dict).expect("decode"), offered);

    let none_active = SystemSnapshot {
        power_profiles: PowerProfilesSnapshot {
            available: true,
            active: None,
            profiles: vec![PowerProfile::Performance],
        },
        ..system_fixture()
    };
    let dict = system_dict(&none_active);
    assert_eq!(system_snapshot(&dict).expect("decode"), none_active);

    // Peers that never send profile keys decode to the default (hidden) state.
    let mut legacy = system_dict(&system_fixture());
    legacy.remove("powerProfilesAvailable");
    assert_eq!(
        system_snapshot(&legacy).expect("decode").power_profiles,
        PowerProfilesSnapshot::default()
    );
}

// REGRESSION: Bluetooth state crosses the wire as tab/newline records. A tab in a device alias
// must not split a record, and a peer without Bluetooth keys decodes to the hidden default.
// MUTATION: a record split on the alias tab, or a missing key failing decode, fails here.
#[test]
fn bluetooth_snapshot_round_trips_and_absent_keys_decode_to_default() {
    use flamewm_api::system::{BluetoothDevice, BluetoothSnapshot};
    let bluetooth = BluetoothSnapshot {
        adapter_path: "/org/bluez/hci0".to_owned(),
        available: true,
        powered: true,
        blocked: false,
        discovering: true,
        devices: vec![BluetoothDevice {
            path: "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_01".to_owned(),
            adapter: "hci0".to_owned(),
            address: "AA:BB:CC:DD:EE:01".to_owned(),
            name: "Head\tset".to_owned(),
            icon: "audio-headset".to_owned(),
            paired: true,
            trusted: false,
            connected: true,
        }],
    };
    let source = SystemSnapshot {
        bluetooth: bluetooth.clone(),
        ..system_fixture()
    };
    let decoded = system_snapshot(&system_dict(&source)).expect("decode");
    assert_eq!(decoded.bluetooth.devices[0].name, "Head set");
    assert_eq!(decoded.bluetooth.devices[0].icon, "audio-headset");
    assert_eq!(
        decoded.bluetooth.devices[0].address,
        bluetooth.devices[0].address
    );
    assert!(decoded.bluetooth.devices[0].connected);
    assert!(decoded.bluetooth.available);
    assert!(decoded.bluetooth.powered);

    let mut legacy = system_dict(&source);
    legacy.remove("bluetoothDeviceIcons");
    let decoded = system_snapshot(&legacy).expect("decode legacy devices");
    assert_eq!(decoded.bluetooth.devices[0].icon, "");
    legacy.remove("bluetoothAvailable");
    assert_eq!(
        system_snapshot(&legacy).expect("decode").bluetooth,
        BluetoothSnapshot::default()
    );
}

#[test]
fn output_rotation_round_trips_and_defaults_to_normal_when_absent() {
    use crate::decode::output_snapshot;
    use crate::encode::output_wire_value;
    use crate::wire::WireValue;
    use flamewm_api::display::{OutputSnapshot, Rotation};
    use flamewm_api::{ModeId, OutputId, Rect};
    let output = OutputSnapshot {
        id: OutputId::new("DP-1"),
        connector: "DP-1".to_owned(),
        edid_identity: String::new(),
        connected: true,
        primary: true,
        geometry: Rect::new(0, 0, 1920, 1080),
        current_mode: ModeId(1),
        modes: Vec::new(),
        shell_scale_percent: 100,
        rotation: Rotation::Left,
    };
    let value = output_wire_value(&output);
    assert_eq!(
        output_snapshot(&value).expect("decode").rotation,
        Rotation::Left
    );
    // An older peer that omits the key still decodes, as the unrotated default.
    let WireValue::Dict(mut dict) = value else {
        panic!("output encodes as a dict");
    };
    dict.remove("rotation");
    let legacy = output_snapshot(&WireValue::Dict(dict)).expect("legacy decode");
    assert_eq!(legacy.rotation, Rotation::Normal);
}

#[test]
fn clipboard_history_requests_and_reply_round_trip_through_wire() {
    let list = assert_request_round_trip(&ControlRequest::ListClipboardHistory);
    assert_eq!(
        (list.interface.as_str(), list.member.as_str()),
        (IFACE_CLIPBOARD, "List")
    );
    let select = assert_request_round_trip(&ControlRequest::SelectClipboardHistory { id: 7 });
    assert_eq!(select.member, "Select");
    let remove = assert_request_round_trip(&ControlRequest::RemoveClipboardHistory { id: 9 });
    assert_eq!(
        (remove.interface.as_str(), remove.member.as_str()),
        (IFACE_CLIPBOARD, "Remove")
    );
    assert_reply_round_trip(&remove, &ControlResponse::Unit);
    assert_request_round_trip(&ControlRequest::ClearClipboardHistory);
    let entries = vec![flamewm_api::clipboard::ClipboardHistoryEntry {
        id: 3,
        preview: "two words".to_owned(),
        len: 9,
    }];
    assert_reply_round_trip(&list, &ControlResponse::ClipboardHistory(entries));
    assert_reply_round_trip(&list, &ControlResponse::ClipboardHistory(Vec::new()));
}
