use super::*;

#[test]
fn properties_rules_exclude_device_statistics_signal() {
    let rules: Vec<String> = NM_PROPERTY_INTERFACES
        .iter()
        .map(|interface| properties_changed_rule(interface))
        .collect();
    assert!(rules.iter().all(|rule| rule.contains("arg0='")));
    assert!(
        rules
            .iter()
            .any(|rule| rule.contains("arg0='org.freedesktop.NetworkManager.Device.Wireless'"))
    );
    assert!(
        rules
            .iter()
            .any(|rule| rule.contains("arg0='org.freedesktop.NetworkManager.Device'"))
    );
    assert!(!rules.iter().any(|rule| rule.contains("Device.Statistics")));
}

#[test]
fn register_with_capabilities_uses_identifier_and_capabilities_only() {
    let message = secret_agent_registration_message().expect("valid registration message");
    assert_eq!(
        message.member().map(|m| m.to_string()).as_deref(),
        Some(REGISTER_WITH_CAPABILITIES)
    );
    let items = message.get_items();
    let signature: String = items
        .iter()
        .map(|item| item.signature().to_string())
        .collect();
    assert_eq!(signature, "su");
    assert!(matches!(&items[0], MessageItem::Str(s) if s == SECRET_AGENT_IDENTIFIER));
    assert!(matches!(&items[1], MessageItem::UInt32(0)));
}

#[test]
fn method_call_helpers_match_direct_construction() {
    let helper = get_all_message(
        NETWORK_MANAGER_SERVICE,
        NETWORK_MANAGER_ROOT,
        NETWORK_MANAGER_INTERFACE,
    )
    .expect("valid GetAll message");
    let direct = Message::new_method_call(
        NETWORK_MANAGER_SERVICE,
        NETWORK_MANAGER_ROOT,
        PROPERTIES_INTERFACE,
        GET_ALL,
    )
    .expect("valid GetAll message")
    .append1(NETWORK_MANAGER_INTERFACE.to_owned());
    assert_eq!(helper.destination(), direct.destination());
    assert_eq!(helper.path(), direct.path());
    assert_eq!(helper.interface(), direct.interface());
    assert_eq!(helper.member(), direct.member());
    assert_eq!(helper.get_items(), direct.get_items());
    assert_eq!(
        helper.member().map(|m| m.to_string()).as_deref(),
        Some(GET_ALL)
    );

    let devices = method_call(
        NETWORK_MANAGER_SERVICE,
        NETWORK_MANAGER_ROOT,
        NETWORK_MANAGER_INTERFACE,
        GET_DEVICES,
    )
    .expect("valid GetDevices message");
    assert_eq!(
        devices.member().map(|m| m.to_string()).as_deref(),
        Some(GET_DEVICES)
    );
    assert_eq!(
        devices.interface().map(|i| i.to_string()).as_deref(),
        Some(NETWORK_MANAGER_INTERFACE)
    );
    assert_eq!(devices.get_items().len(), 0);
}

#[test]
fn access_point_parser_decodes_ssid_security_and_strength() {
    let values = vec![
        ("Ssid".to_owned(), MessageItem::from(&b"FlameNet"[..])),
        ("Strength".to_owned(), MessageItem::Byte(87)),
        ("Flags".to_owned(), MessageItem::UInt32(1)),
        ("WpaFlags".to_owned(), MessageItem::UInt32(0)),
        ("RsnFlags".to_owned(), MessageItem::UInt32(0)),
    ];
    let item = MessageItem::from_dict(values.into_iter().map(Ok::<_, FlameError>))
        .expect("valid D-Bus dictionary");
    assert_eq!(
        parse_access_point_properties(Some(&item)).expect("valid access point"),
        AccessPointProperties {
            ssid: "FlameNet".to_owned(),
            ssid_bytes: b"FlameNet".to_vec(),
            strength_percent: 87,
            secured: true,
            security: NetworkSecurity::Unknown,
            device: String::new(),
        }
    );
}

#[test]
fn header_label_never_claims_connection_when_disconnected() {
    assert_eq!(header_label_for(None, false), "Not connected");
    let connected = AccessPoint {
        path: "/nm/ap/1".to_owned(),
        device_path: "/nm/dev/0".to_owned(),
        interface: "wlan0".to_owned(),
        ssid: "FlameNet".to_owned(),
        ssid_bytes: b"FlameNet".to_vec(),
        strength_percent: 80,
        secured: true,
        security: NetworkSecurity::WpaPsk,
        known: true,
        profile_path: String::new(),
    };
    assert_eq!(header_label_for(Some(&connected), true), "FlameNet");
}

// REGRESSION: the header must name the connected SSID once the active path is known, even when
// the scan was published before the primary connection arrived (live host: wlan0 connected to
// "LinsaFTW Guest" while the popup read "Connected to Not connected").
// MUTATION: recomputing the label only on AP publish keeps "Not connected" after the path arrives.
#[test]
fn header_label_follows_active_path_when_it_arrives_after_scan() {
    let scan = vec![AccessPoint {
        path: "/nm/ap/7".to_owned(),
        device_path: "/nm/dev/0".to_owned(),
        interface: "wlan0".to_owned(),
        ssid: "LinsaFTW Guest".to_owned(),
        ssid_bytes: b"LinsaFTW Guest".to_vec(),
        strength_percent: 97,
        secured: true,
        security: NetworkSecurity::WpaPsk,
        known: true,
        profile_path: String::new(),
    }];
    assert_eq!(header_label_for_active("", &scan), "Not connected");
    assert_eq!(header_label_for_active("/nm/ap/7", &scan), "LinsaFTW Guest");
    assert_eq!(header_label_for_active("/nm/ap/9", &scan), "");
    assert_eq!(header_label_for_active("", &[]), "Not connected");
}

#[test]
fn header_label_keeps_placeholder_free_when_active_ap_absent_from_scan() {
    // Active AP path set but no matching scan entry: no name is known, so the
    // header must not claim "Not connected" (the shell shows "Hidden network").
    assert_eq!(header_label_for(None, true), "");
    assert_eq!(header_label_for(None, false), "Not connected");
}

#[test]
fn profile_parser_ignores_non_wireless_profiles() {
    let connection = MessageItem::from_dict(
        vec![("id".to_owned(), MessageItem::Str("wired".to_owned()))]
            .into_iter()
            .map(Ok::<_, FlameError>),
    )
    .expect("valid profile section");
    let item = MessageItem::new_dict(vec![(
        MessageItem::Str("connection".to_owned()),
        connection,
    )])
    .expect("valid profile settings");
    assert_eq!(
        parse_profile_identity(Some(&item)).expect("valid profile"),
        None
    );
}

#[test]
fn secret_agent_parser_preserves_requested_setting_without_secret_data() {
    let message = secret_agent_call_with(
        SECRET_AGENT_INTERFACE,
        GET_SECRETS,
        &valid_get_secrets_items(),
    );
    match parse_secret_agent_call(&message).expect("valid SecretAgent call") {
        SecretAgentCall::GetSecrets {
            profile,
            setting_name,
            secret_key,
            ..
        } => {
            assert_eq!(profile, "/org/freedesktop/NetworkManager/Settings/1");
            assert_eq!(setting_name, "802-11-wireless-security");
            assert_eq!(secret_key, "psk");
        }
        SecretAgentCall::CancelGetSecrets { .. } => panic!("GetSecrets parsed as cancel"),
        SecretAgentCall::SendReply { .. } => panic!("GetSecrets parsed as reply"),
    }
}

#[test]
fn secret_agent_parser_marks_hintless_get_secrets_as_empty_key() {
    let mut items = valid_get_secrets_items();
    items[3] = MessageItem::from(&[] as &[&str]);
    let message = secret_agent_call_with(SECRET_AGENT_INTERFACE, GET_SECRETS, &items);
    match parse_secret_agent_call(&message).expect("valid SecretAgent call") {
        #[allow(clippy::assert_is_empty)]
        SecretAgentCall::GetSecrets { secret_key, .. } => assert!(secret_key.is_empty()),
        SecretAgentCall::CancelGetSecrets { .. } => panic!("GetSecrets parsed as cancel"),
        SecretAgentCall::SendReply { .. } => panic!("GetSecrets parsed as reply"),
    }
}

/// Parses a `GetSecrets` call carrying `flags` and returns `(may_interact, request_new)`.
fn parsed_get_secrets_flags(flags: u32) -> (bool, bool) {
    let mut items = valid_get_secrets_items();
    items[4] = MessageItem::UInt32(flags);
    let message = secret_agent_call_with(SECRET_AGENT_INTERFACE, GET_SECRETS, &items);
    match parse_secret_agent_call(&message).expect("valid SecretAgent call") {
        SecretAgentCall::GetSecrets {
            may_interact,
            request_new,
            ..
        } => (may_interact, request_new),
        _ => panic!("GetSecrets must parse as GetSecrets"),
    }
}

#[test]
fn secret_agent_get_secrets_flags_gate_user_interaction() {
    // Background requests carry no interaction bit: the agent must not prompt.
    assert_eq!(parsed_get_secrets_flags(0), (false, false));
    // REQUEST_NEW implies interaction (NMSecretAgentGetSecretsFlags docs).
    assert_eq!(
        parsed_get_secrets_flags(GET_SECRETS_FLAG_REQUEST_NEW),
        (true, true)
    );
    assert_eq!(
        parsed_get_secrets_flags(GET_SECRETS_FLAG_ALLOW_INTERACTION),
        (true, false)
    );
    assert_eq!(
        parsed_get_secrets_flags(GET_SECRETS_FLAG_USER_REQUESTED),
        (true, false)
    );
    assert_eq!(
        parsed_get_secrets_flags(GET_SECRETS_FLAG_ALLOW_INTERACTION | GET_SECRETS_FLAG_REQUEST_NEW),
        (true, true)
    );
}

#[test]
fn no_secrets_reply_names_the_no_secrets_error() {
    // Pinned to the name libnm derives from NMSecretAgentError nick "NoSecrets".
    assert_eq!(
        NO_SECRETS,
        "org.freedesktop.NetworkManager.SecretAgent.NoSecrets"
    );
    let mut call = Message::new_method_call(
        NETWORK_MANAGER_SERVICE,
        SECRET_AGENT_PATH,
        SECRET_AGENT_INTERFACE,
        GET_SECRETS,
    )
    .expect("valid SecretAgent call");
    call.set_serial(1);
    // The helper answers the received call (`Message::error` replies to its receiver), as the
    // production path does with the stored GetSecrets call. Passing a reply aborts inside libdbus.
    let mut reply = no_secrets_reply(call).expect("NoSecrets reply");
    match reply.as_result() {
        Err(error) => assert_eq!(error.name(), Some(NO_SECRETS)),
        Ok(_) => panic!("NoSecrets must be an error reply"),
    }
}

#[test]
fn device_signal_requests_ap_refresh_only_for_changed_ap_or_scan() {
    let cached = WifiDevice {
        interface: String::new(),
        active_connection: "/c/3".to_owned(),
        active_access_point: "/ap/7".to_owned(),
        last_scan: Some(10),
        state: 100,
        ..WifiDevice::default()
    };
    let signal = |ap: Option<&str>, scan: Option<i64>| NetworkManagerProperties {
        active_access_point: ap.map(str::to_owned),
        last_scan: scan,
        ..NetworkManagerProperties::default()
    };
    // New ActiveAccessPoint: device read, which queues the AP list.
    let changed_ap = device_signal_refresh(Some(&cached), &signal(Some("/ap/8"), None));
    assert!(changed_ap.device && changed_ap.access_points);
    // New LastScan only: AP list refresh without a device read.
    let changed_scan = device_signal_refresh(Some(&cached), &signal(None, Some(11)));
    assert!(!changed_scan.device && changed_scan.access_points);
    // ActiveAccessPoint cleared to "/" is a change to "no AP".
    let cleared = device_signal_refresh(Some(&cached), &signal(Some("/"), None));
    assert!(cleared.access_points);
    // Unchanged device: nothing requested.
    let unchanged = device_signal_refresh(Some(&cached), &signal(Some("/ap/7"), Some(10)));
    assert_eq!(unchanged, DeviceRefresh::default());
    // Undiscovered device: device read so the adapter learns it.
    let unknown = device_signal_refresh(None, &signal(None, Some(1)));
    assert!(unknown.device && !unknown.access_points);
}

#[test]
fn failed_scan_queue_does_not_block_next_scan() {
    let mut controller = NetworkController::default();
    controller.service_appeared();
    assert!(matches!(
        controller.request_scan(),
        Ok(Some(
            flamewm_integrations_core::network::NetworkIntent::Scan
        ))
    ));
    let devices = vec!["/org/freedesktop/NetworkManager/Devices/1".to_owned()];
    let result = queue_scan_requests(&mut controller, &devices, |_| {
        Err(FlameError::unavailable("injected queue failure"))
    });
    assert!(result.is_err());
    assert!(matches!(
        controller.request_scan(),
        Ok(Some(
            flamewm_integrations_core::network::NetworkIntent::Scan
        ))
    ));
}

/// Builds a `GetAll` dict from `(key, value)` pairs; object-path values use `ObjectPath`.
fn dict_item(entries: Vec<(&str, MessageItem)>) -> MessageItem {
    MessageItem::from_dict(
        entries
            .into_iter()
            .map(|(key, value)| Ok::<_, FlameError>((key.to_owned(), value))),
    )
    .expect("valid properties dict")
}

fn path_item(path: &str) -> MessageItem {
    MessageItem::ObjectPath(object_path(path.to_owned()).expect("valid path"))
}

/// Real shapes (captured from `NetworkManager` 1.4x on wlan0): `ActiveAccessPoint` is served by
/// `Device.Wireless` only; the `Device` `GetAll` carries no such key.
#[test]
fn wireless_active_access_point_comes_from_device_wireless_not_device() {
    let device = dict_item(vec![
        ("DeviceType", MessageItem::UInt32(2)),
        (
            "ActiveConnection",
            path_item("/org/freedesktop/NetworkManager/ActiveConnection/8"),
        ),
    ]);
    let parsed = parse_device_properties(Some(&device)).expect("valid device");
    assert!(parsed.is_wifi);
    assert_eq!(
        parsed.active_connection,
        "/org/freedesktop/NetworkManager/ActiveConnection/8"
    );

    let connected = dict_item(vec![(
        "ActiveAccessPoint",
        path_item("/org/freedesktop/NetworkManager/AccessPoint/98"),
    )]);
    assert_eq!(
        parse_wireless_active_access_point(Some(&connected)).expect("valid wireless"),
        "/org/freedesktop/NetworkManager/AccessPoint/98"
    );
}

#[test]
fn wireless_active_access_point_slash_means_disconnected() {
    let disconnected = dict_item(vec![("ActiveAccessPoint", path_item("/"))]);
    assert_eq!(
        parse_wireless_active_access_point(Some(&disconnected)).expect("valid wireless"),
        ""
    );
}

const AP: &str = "/org/freedesktop/NetworkManager/AccessPoint/9";
const DEV: &str = "/org/freedesktop/NetworkManager/Devices/2";
const PROFILE: &str = "/org/freedesktop/NetworkManager/Settings/5";

#[test]
fn successful_new_network_attempt_keeps_its_profile() {
    let mut attempts = ConnectAttempts::default();
    let id = attempts.begin(AP.to_owned(), DEV.to_owned(), true);
    assert_eq!(
        attempts.on_profile_created(id, PROFILE.to_owned()),
        AttemptEffect::None
    );
    assert_eq!(attempts.on_device_state(DEV, 40, 0), AttemptEffect::None);
    assert_eq!(attempts.on_device_state(DEV, 100, 0), AttemptEffect::None);
    assert!(!attempts.is_busy());
}

#[test]
fn rejected_new_network_deletes_only_its_created_profile_and_reprompts() {
    let mut attempts = ConnectAttempts::default();
    let id = attempts.begin(AP.to_owned(), DEV.to_owned(), true);
    let _ = attempts.on_profile_created(id, PROFILE.to_owned());
    assert_eq!(attempts.on_device_state(DEV, 40, 0), AttemptEffect::None);
    assert_eq!(
        attempts.on_device_state(DEV, 120, DEVICE_REASON_SUPPLICANT_DISCONNECT),
        AttemptEffect::RetryNewNetwork {
            access_point: AP.to_owned(),
            profile: Some(PROFILE.to_owned()),
            authentication_retry: true,
        }
    );
    assert!(!attempts.is_busy());
}

#[test]
fn rejection_before_profile_reply_defers_the_delete_until_the_profile_is_known() {
    let mut attempts = ConnectAttempts::default();
    let id = attempts.begin(AP.to_owned(), DEV.to_owned(), true);
    assert_eq!(attempts.on_device_state(DEV, 40, 0), AttemptEffect::None);
    assert_eq!(
        attempts.on_device_state(DEV, 120, DEVICE_REASON_NO_SECRETS),
        AttemptEffect::None
    );
    assert!(attempts.is_busy());
    assert_eq!(
        attempts.on_profile_created(id, PROFILE.to_owned()),
        AttemptEffect::RetryNewNetwork {
            access_point: AP.to_owned(),
            profile: Some(PROFILE.to_owned()),
            authentication_retry: true,
        }
    );
    assert!(!attempts.is_busy());
}

#[test]
fn rejected_add_reprompts_without_deleting_anything() {
    let mut attempts = ConnectAttempts::default();
    let id = attempts.begin(AP.to_owned(), DEV.to_owned(), true);
    assert_eq!(
        attempts.on_request_failed(id),
        AttemptEffect::RetryNewNetwork {
            access_point: AP.to_owned(),
            profile: None,
            authentication_retry: false,
        }
    );
}

#[test]
fn rejected_saved_profile_reprompts_and_is_never_deleted() {
    let mut attempts = ConnectAttempts::default();
    let _ = attempts.begin(AP.to_owned(), DEV.to_owned(), false);
    assert_eq!(attempts.on_device_state(DEV, 40, 0), AttemptEffect::None);
    // The effect type carries no profile, so a saved profile cannot be deleted from it.
    assert_eq!(
        attempts.on_device_state(DEV, 120, DEVICE_REASON_SUPPLICANT_CONFIG_FAILED),
        AttemptEffect::RetrySavedNetwork {
            access_point: AP.to_owned(),
            authentication_retry: false,
        }
    );
    assert!(!attempts.is_busy());
}

#[test]
fn saved_profile_activation_error_is_not_a_password_prompt() {
    let mut attempts = ConnectAttempts::default();
    let id = attempts.begin(AP.to_owned(), DEV.to_owned(), false);
    assert_eq!(attempts.on_request_failed(id), AttemptEffect::None);
    assert!(!attempts.is_busy());
}

#[test]
fn non_credential_failure_clears_without_prompt_or_delete() {
    let mut attempts = ConnectAttempts::default();
    let id = attempts.begin(AP.to_owned(), DEV.to_owned(), true);
    let _ = attempts.on_profile_created(id, PROFILE.to_owned());
    let _ = attempts.on_device_state(DEV, 40, 0);
    // NMDeviceStateReason 5 is IP_CONFIG_UNAVAILABLE, not a credential failure.
    assert_eq!(attempts.on_device_state(DEV, 120, 5), AttemptEffect::None);
    assert!(!attempts.is_busy());
}

#[test]
fn previous_connection_disconnect_before_activation_is_ignored() {
    let mut attempts = ConnectAttempts::default();
    let _ = attempts.begin(AP.to_owned(), DEV.to_owned(), true);
    assert_eq!(attempts.on_device_state(DEV, 30, 0), AttemptEffect::None);
    assert!(attempts.is_busy());
}

#[test]
fn stale_profile_reply_and_other_device_signals_are_ignored() {
    let mut attempts = ConnectAttempts::default();
    let stale = attempts.begin(AP.to_owned(), DEV.to_owned(), true);
    let current = attempts.begin(AP.to_owned(), DEV.to_owned(), true);
    assert_ne!(stale, current);
    assert_eq!(
        attempts.on_profile_created(stale, PROFILE.to_owned()),
        AttemptEffect::None
    );
    assert_eq!(
        attempts.on_device_state("/org/freedesktop/NetworkManager/Devices/7", 120, 8),
        AttemptEffect::None
    );
    assert!(attempts.is_busy());
}

#[test]
fn cancelled_attempt_clears_and_later_failure_has_no_effect() {
    let mut attempts = ConnectAttempts::default();
    let _ = attempts.begin(AP.to_owned(), DEV.to_owned(), false);
    attempts.clear();
    assert!(!attempts.is_busy());
    assert_eq!(
        attempts.on_device_state(DEV, 120, DEVICE_REASON_NO_SECRETS),
        AttemptEffect::None
    );
}

#[test]
fn saved_attempt_answers_agent_requests_but_new_attempt_does_not() {
    let mut attempts = ConnectAttempts::default();
    assert_eq!(attempts.saved_access_point(), None);
    let _ = attempts.begin(AP.to_owned(), DEV.to_owned(), true);
    assert_eq!(attempts.saved_access_point(), None);
    attempts.clear();
    let _ = attempts.begin(AP.to_owned(), DEV.to_owned(), false);
    assert_eq!(attempts.saved_access_point(), Some(AP));
}

#[test]
fn device_state_signal_parses_new_state_and_reason() {
    let items = vec![
        MessageItem::UInt32(120),
        MessageItem::UInt32(40),
        MessageItem::UInt32(DEVICE_REASON_SUPPLICANT_TIMEOUT),
    ];
    match parse_device_state_changed(items, DEV.to_owned()) {
        Ok(Incoming::DeviceStateChanged {
            path,
            new_state,
            reason,
        }) => assert_eq!((path.as_str(), new_state, reason), (DEV, 120, 11)),
        _ => panic!("device StateChanged parsed incorrectly"),
    }
    let short = vec![MessageItem::UInt32(120)];
    assert!(parse_device_state_changed(short, DEV.to_owned()).is_err());
}

#[test]
fn submit_plan_creates_profile_only_for_unknown_networks() {
    assert_eq!(
        secret_submit_plan(&SecretPrompt::NewNetwork {
            access_point: AP.to_owned(),
        }),
        SecretSubmitPlan::CreateProfile {
            access_point: AP.to_owned(),
        }
    );
    assert_eq!(
        secret_submit_plan(&SecretPrompt::SavedNetwork {
            access_point: AP.to_owned(),
        }),
        SecretSubmitPlan::UpdateSavedProfile {
            access_point: AP.to_owned(),
        }
    );
}

#[test]
fn known_network_credential_failure_reprompts_and_submit_updates_not_creates() {
    let mut attempts = ConnectAttempts::default();
    let _ = attempts.begin(AP.to_owned(), DEV.to_owned(), false);
    assert_eq!(attempts.on_device_state(DEV, 40, 0), AttemptEffect::None);
    let AttemptEffect::RetrySavedNetwork {
        access_point,
        authentication_retry: true,
    } = attempts.on_device_state(DEV, 120, DEVICE_REASON_NO_SECRETS)
    else {
        panic!("known-network credential failure must reprompt");
    };
    assert_eq!(
        secret_submit_plan(&SecretPrompt::SavedNetwork { access_point }),
        SecretSubmitPlan::UpdateSavedProfile {
            access_point: AP.to_owned(),
        }
    );
}

fn security_entries(settings: &MessageItem) -> Vec<(String, MessageItem)> {
    let sections = dict_entries(settings);
    let (_, security) = sections
        .iter()
        .find(|(name, _)| name == "802-11-wireless-security")
        .expect("security section");
    dict_entries(security)
}

fn dict_entries(item: &MessageItem) -> Vec<(String, MessageItem)> {
    let MessageItem::Dict(dict) = item else {
        panic!("expected a dictionary");
    };
    dict.clone()
        .into_vec()
        .into_iter()
        .map(|(key, value)| {
            (
                item_string(&key, "test key").expect("string key"),
                unwrap_variant(value),
            )
        })
        .collect()
}

fn saved_settings_fixture() -> MessageItem {
    let connection = MessageItem::from_dict(
        vec![
            ("id".to_owned(), MessageItem::Str("Home".to_owned())),
            (
                "type".to_owned(),
                MessageItem::Str("802-11-wireless".to_owned()),
            ),
        ]
        .into_iter()
        .map(Ok::<_, FlameError>),
    )
    .expect("valid connection");
    let security = MessageItem::from_dict(
        vec![
            (
                "key-mgmt".to_owned(),
                MessageItem::Str("wpa-psk".to_owned()),
            ),
            ("psk".to_owned(), MessageItem::Str("old-secret".to_owned())),
            ("psk-flags".to_owned(), MessageItem::UInt32(1)),
        ]
        .into_iter()
        .map(Ok::<_, FlameError>),
    )
    .expect("valid security");
    MessageItem::new_dict(vec![
        (MessageItem::Str("connection".to_owned()), connection),
        (
            MessageItem::Str("802-11-wireless-security".to_owned()),
            security,
        ),
    ])
    .expect("valid settings")
}

#[test]
fn saved_profile_update_replaces_only_psk_and_keeps_other_settings() {
    let updated = saved_profile_update_settings(saved_settings_fixture(), "new-secret")
        .expect("update settings");
    let sections = dict_entries(&updated);
    let (_, connection) = sections
        .iter()
        .find(|(name, _)| name == "connection")
        .expect("connection section");
    assert_eq!(
        dict_entries(connection)
            .iter()
            .find(|(key, _)| key == "id")
            .map(|(_, value)| value.clone()),
        Some(MessageItem::Str("Home".to_owned()))
    );
    let security = security_entries(&updated);
    let keys: Vec<&str> = security.iter().map(|(key, _)| key.as_str()).collect();
    assert_eq!(keys.len(), 3, "only key-mgmt, psk and psk-flags: {keys:?}");
    let value = |wanted: &str| {
        security
            .iter()
            .find(|(key, _)| key == wanted)
            .map(|(_, value)| value.clone())
    };
    assert_eq!(
        value("key-mgmt"),
        Some(MessageItem::Str("wpa-psk".to_owned()))
    );
    assert_eq!(
        value("psk"),
        Some(MessageItem::Str("new-secret".to_owned()))
    );
    assert_eq!(value("psk-flags"), Some(MessageItem::UInt32(0)));
    assert!(!format!("{updated:?}").contains("old-secret"));
}

#[test]
fn saved_profile_update_rejects_profile_without_wireless_security() {
    let open = MessageItem::new_dict(vec![(
        MessageItem::Str("connection".to_owned()),
        MessageItem::from_dict(
            vec![("id".to_owned(), MessageItem::Str("Cafe".to_owned()))]
                .into_iter()
                .map(Ok::<_, FlameError>),
        )
        .expect("valid connection"),
    )])
    .expect("valid settings");
    assert!(saved_profile_update_settings(open, "new-secret").is_err());
}

#[test]
fn update_message_targets_saved_profile_with_psk_flags_zero() {
    let settings = saved_profile_update_settings(saved_settings_fixture(), "new-secret")
        .expect("update settings");
    let message = update_connection_message(PROFILE, settings).expect("valid Update call");
    assert_eq!(
        message.path().map(|path| path.to_string()),
        Some(PROFILE.to_owned())
    );
    assert_eq!(
        message.interface().map(|name| name.to_string()),
        Some(SETTINGS_CONNECTION_INTERFACE.to_owned())
    );
    assert_eq!(
        message.member().map(|name| name.to_string()),
        Some("Update".to_owned())
    );
    let items = message.get_items();
    assert_eq!(items.len(), 1);
    let security = security_entries(&items[0]);
    assert_eq!(security.len(), 3);
    assert!(security.contains(&("psk-flags".to_owned(), MessageItem::UInt32(0))));
    assert!(security.contains(&("psk".to_owned(), MessageItem::Str("new-secret".to_owned()))));
    assert!(!format!("{items:?}").contains("old-secret"));
}

#[test]
fn failing_secret_event_does_not_abort_remaining_batch() {
    let events = vec![
        Incoming::SecretAgent(SecretAgentCall::CancelGetSecrets {
            profile: "/profile/1".to_owned(),
            setting_name: "802-11-wireless-security".to_owned(),
            reply: None,
        }),
        Incoming::SecretAgent(SecretAgentCall::CancelGetSecrets {
            profile: "/profile/2".to_owned(),
            setting_name: "802-11-wireless-security".to_owned(),
            reply: None,
        }),
    ];
    let mut applied = 0usize;
    dispatch_incoming(events, |_event| {
        applied += 1;
        if applied == 1 {
            return Err(FlameError::new(
                ErrorCode::NotFound,
                "NetworkManager secret request has no saved access point",
            ));
        }
        Ok(())
    });
    assert_eq!(applied, 2, "second queued event was never dispatched");
}

fn settings_item() -> MessageItem {
    MessageItem::ObjectPath(
        object_path("/org/freedesktop/NetworkManager/Settings/1".to_owned()).expect("valid path"),
    )
}

fn peer_call(member: &str) -> Message {
    secret_agent_call_with(
        SECRET_AGENT_INTERFACE,
        member,
        &[empty_dict(), settings_item()],
    )
}

fn assert_empty_return(message: &Message) {
    match parse_secret_agent_call(message).expect("call is not fatal") {
        SecretAgentCall::SendReply { reply: Some(reply) } => {
            assert_eq!(reply.msg_type(), MessageType::MethodReturn);
            assert_eq!(reply.get_items().len(), 0);
        }
        _ => panic!("call must produce an empty method return"),
    }
}

#[test]
fn secret_agent_save_and_delete_secrets_reply_with_empty_return() {
    for member in ["SaveSecrets", "DeleteSecrets"] {
        assert_empty_return(&peer_call(member));
    }
}

#[test]
fn secret_agent_unknown_member_replies_unknown_method() {
    assert_error_reply(&peer_call("FutureMethod"), UNKNOWN_METHOD);
}

fn secret_agent_call_with(interface: &str, member: &str, items: &[MessageItem]) -> Message {
    let mut message = Message::new_method_call(
        NETWORK_MANAGER_SERVICE,
        SECRET_AGENT_PATH,
        interface,
        member,
    )
    .expect("valid SecretAgent call");
    // libdbus aborts on method_return()/error() when the call serial is 0.
    message.set_serial(1);
    message.append_items(items);
    message
}

fn valid_get_secrets_items() -> Vec<MessageItem> {
    vec![
        empty_dict(),
        settings_item(),
        MessageItem::Str("802-11-wireless-security".to_owned()),
        MessageItem::from(&["psk", "unused"][..]),
        MessageItem::UInt32(0),
    ]
}

fn assert_error_reply(message: &Message, expected: &str) {
    match parse_secret_agent_call(message).expect("bad SecretAgent call is answered, not fatal") {
        SecretAgentCall::SendReply {
            reply: Some(mut reply),
        } => match reply.as_result() {
            Err(error) => assert_eq!(error.name(), Some(expected)),
            Ok(_) => panic!("bad SecretAgent call must produce an error reply"),
        },
        _ => panic!("bad SecretAgent call must produce an error reply"),
    }
}

#[test]
fn secret_agent_wrong_interface_replies_unknown_interface() {
    let message =
        secret_agent_call_with("org.example.Wrong", GET_SECRETS, &valid_get_secrets_items());
    assert_error_reply(&message, "org.freedesktop.DBus.Error.UnknownInterface");
}

#[test]
fn secret_agent_get_secrets_wrong_arity_replies_invalid_args() {
    let mut items = valid_get_secrets_items();
    items.pop();
    let message = secret_agent_call_with(SECRET_AGENT_INTERFACE, GET_SECRETS, &items);
    assert_error_reply(&message, "org.freedesktop.DBus.Error.InvalidArgs");
}

#[test]
fn secret_agent_get_secrets_non_dict_connection_replies_invalid_args() {
    let mut items = valid_get_secrets_items();
    items[0] = MessageItem::Str("not-a-dict".to_owned());
    let message = secret_agent_call_with(SECRET_AGENT_INTERFACE, GET_SECRETS, &items);
    assert_error_reply(&message, "org.freedesktop.DBus.Error.InvalidArgs");
}

#[test]
fn secret_agent_cancel_with_args_replies_invalid_args() {
    let message = secret_agent_call_with(
        SECRET_AGENT_INTERFACE,
        CANCEL_GET_SECRETS,
        &[MessageItem::Str("unexpected".to_owned())],
    );
    assert_error_reply(&message, "org.freedesktop.DBus.Error.InvalidArgs");
}

#[test]
fn secret_agent_cancel_preserves_profile_and_setting() {
    let message = secret_agent_call_with(
        SECRET_AGENT_INTERFACE,
        CANCEL_GET_SECRETS,
        &[
            settings_item(),
            MessageItem::Str("802-11-wireless-security".to_owned()),
        ],
    );
    match parse_secret_agent_call(&message).expect("valid cancellation") {
        SecretAgentCall::CancelGetSecrets {
            profile,
            setting_name,
            reply,
        } => {
            assert_eq!(profile, "/org/freedesktop/NetworkManager/Settings/1");
            assert_eq!(setting_name, "802-11-wireless-security");
            assert!(reply.is_some());
        }
        _ => panic!("cancellation parsed as a different call"),
    }
}

#[test]
fn secret_agent_only_accepts_matching_wifi_psk_requests() {
    let setting = "802-11-wireless-security";
    assert!(matches_wifi_psk_request(
        Some("/profile/1"),
        "/profile/1",
        Some(NetworkSecurity::WpaPsk),
        setting,
        "psk"
    ));
    assert!(matches_wifi_psk_request(
        Some("/profile/1"),
        "/profile/1",
        Some(NetworkSecurity::Sae),
        setting,
        ""
    ));
    assert!(!matches_wifi_psk_request(
        Some("/profile/1"),
        "/profile/2",
        Some(NetworkSecurity::WpaPsk),
        setting,
        "psk"
    ));
    assert!(!matches_wifi_psk_request(
        None,
        "/profile/1",
        Some(NetworkSecurity::WpaPsk),
        setting,
        "psk"
    ));
    assert!(!matches_wifi_psk_request(
        Some("/profile/1"),
        "/profile/1",
        Some(NetworkSecurity::WpaEap),
        setting,
        "psk"
    ));
    assert!(!matches_wifi_psk_request(
        Some("/profile/1"),
        "/profile/1",
        Some(NetworkSecurity::WpaPsk),
        "802-1x",
        "psk"
    ));
    assert!(!matches_wifi_psk_request(
        Some("/profile/1"),
        "/profile/1",
        Some(NetworkSecurity::WpaPsk),
        setting,
        "wep-key0"
    ));
}

#[test]
fn saved_secret_identity_excludes_newly_created_profiles() {
    let mut attempts = ConnectAttempts::default();
    let _ = attempts.begin("/ap/1".to_owned(), "/device/1".to_owned(), false);
    attempts.current.as_mut().unwrap().profile = Some("/settings/1".to_owned());
    assert_eq!(attempts.saved_profile(), Some("/settings/1"));
    let id = attempts.begin("/ap/2".to_owned(), "/device/1".to_owned(), true);
    let _ = attempts.on_profile_created(id, "/settings/2".to_owned());
    assert_eq!(attempts.saved_profile(), None);
}

#[test]
fn profile_refresh_commits_after_error_timeout_and_unreadable_replies() {
    let identity = WirelessProfile {
        ssid: b"home".to_vec(),
        security: NetworkSecurity::WpaPsk,
    };
    let mut refresh = ProfileRefresh {
        generation: 3,
        id: 9,
        remaining: 3,
        wireless: BTreeMap::new(),
        metadata: BTreeMap::new(),
    };
    assert!(!refresh.settle(3, 9, "/profile/1".to_owned(), (None, None)));
    assert!(!refresh.settle(3, 9, "/profile/2".to_owned(), (None, None)));
    assert!(refresh.settle(
        3,
        9,
        "/profile/3".to_owned(),
        (Some(identity), Some(("home".to_owned(), true))),
    ));
    assert_eq!(refresh.wireless.len(), 1);
    assert_eq!(refresh.metadata.len(), 1);
}

#[test]
fn profile_refresh_ignores_replies_from_another_pass() {
    let mut refresh = ProfileRefresh {
        generation: 3,
        id: 9,
        remaining: 1,
        wireless: BTreeMap::new(),
        metadata: BTreeMap::new(),
    };
    assert!(!refresh.settle(3, 8, "/profile/1".to_owned(), (None, None)));
    assert!(!refresh.settle(2, 9, "/profile/1".to_owned(), (None, None)));
    assert_eq!(refresh.remaining, 1);
}

#[test]
fn wifi_rows_use_active_settings_path_and_never_guess_ambiguous_profiles() {
    let profile = WirelessProfile {
        ssid: b"home".to_vec(),
        security: NetworkSecurity::WpaPsk,
    };
    let profiles = BTreeMap::from([
        ("/settings/1".to_owned(), profile.clone()),
        ("/settings/2".to_owned(), profile),
    ]);
    let ap = AccessPointProperties {
        device: "/device/1".to_owned(),
        ssid_bytes: b"home".to_vec(),
        security: NetworkSecurity::WpaPsk,
        ..AccessPointProperties::default()
    };
    let mut devices = BTreeMap::from([(
        "/device/1".to_owned(),
        WifiDevice {
            active_connection: "/active/7".to_owned(),
            active_access_point: "/ap/1".to_owned(),
            ..WifiDevice::default()
        },
    )]);
    assert_eq!(
        wifi_profile_for_row(&devices, &profiles, "/ap/1", &ap),
        None
    );
    devices.get_mut("/device/1").unwrap().active_profile = Some("/settings/2".to_owned());
    assert_eq!(
        wifi_profile_for_row(&devices, &profiles, "/ap/1", &ap),
        Some("/settings/2")
    );
    assert_eq!(
        wifi_profile_for_row(&devices, &profiles, "/ap/2", &ap),
        None
    );
    let unique = BTreeMap::from([("/settings/1".to_owned(), profiles["/settings/1"].clone())]);
    assert_eq!(
        wifi_profile_for_row(&devices, &unique, "/ap/2", &ap),
        Some("/settings/1")
    );
    // A stale or missing active profile must not fall back to a different profile.
    assert_eq!(wifi_profile_for_row(&devices, &unique, "/ap/1", &ap), None);
}

#[test]
fn forgetting_captures_only_exact_active_profiles_and_rechecks_identity() {
    let mut devices = BTreeMap::from([(
        "/device/1".to_owned(),
        WifiDevice {
            active_connection: "/active/7".to_owned(),
            ..WifiDevice::default()
        },
    )]);
    // An unidentified active object could belong to the profile being deleted.
    assert!(wifi_active_for_forget(&devices, "/settings/1").is_err());
    devices.get_mut("/device/1").unwrap().active_profile = Some("/settings/2".to_owned());
    assert_eq!(
        wifi_active_for_forget(&devices, "/settings/1")
            .unwrap()
            .len(),
        0
    );
    let active = wifi_active_for_forget(&devices, "/settings/2").unwrap();
    assert_eq!(
        active,
        vec![("/device/1".to_owned(), "/active/7".to_owned())]
    );
    assert!(wifi_active_still_matches(
        &devices,
        "/device/1",
        "/active/7",
        "/settings/2"
    ));
    // A newer connection or a changed profile must never be disconnected by
    // the delayed Delete reply.
    devices.get_mut("/device/1").unwrap().active_connection = "/active/8".to_owned();
    assert!(!wifi_active_still_matches(
        &devices,
        "/device/1",
        "/active/7",
        "/settings/2"
    ));
    devices.get_mut("/device/1").unwrap().active_connection = "/active/7".to_owned();
    devices.get_mut("/device/1").unwrap().active_profile = Some("/settings/3".to_owned());
    assert!(!wifi_active_still_matches(
        &devices,
        "/device/1",
        "/active/7",
        "/settings/2"
    ));
    devices.remove("/device/1");
    assert!(!wifi_active_still_matches(
        &devices,
        "/device/1",
        "/active/7",
        "/settings/2"
    ));
}

#[test]
fn active_profile_reply_must_match_current_connection_and_probe() {
    let mut device = WifiDevice {
        active_connection: "/active/7".to_owned(),
        active_profile_probe: Some(12),
        ..WifiDevice::default()
    };
    assert!(device.accepts_active_profile_reply("/active/7", 12));
    assert!(!device.accepts_active_profile_reply("/active/8", 12));
    assert!(!device.accepts_active_profile_reply("/active/7", 11));
    // The same object path may be reused after disconnect and reconnect.
    device.active_profile_probe = Some(13);
    assert!(!device.accepts_active_profile_reply("/active/7", 12));
}

#[test]
fn saved_profile_password_guard_lends_text_then_empties_on_take() {
    // The guard holds the password for the saved-profile update; `as_str` only borrows it, so
    // the same guard still owns the text. `take` moves the text out and leaves the guard empty;
    // dropping a non-empty guard is what wipes the text.
    let mut guard = SecretGuard::new("saved-pass".to_owned());
    assert_eq!(guard.as_str(), "saved-pass");
    assert_eq!(guard.take(), "saved-pass");
    assert_eq!(guard.as_str(), "");
}

#[test]
fn hidden_join_settings_announce_the_ssid_with_the_hidden_flag() {
    let open = super::actions::hidden_wifi_settings(b"Office", None).expect("open settings");
    let sections = dict_entries(&open);
    assert!(
        sections
            .iter()
            .all(|(name, _)| name != "802-11-wireless-security"),
        "an open hidden join carries no security section"
    );
    let (_, wireless) = sections
        .iter()
        .find(|(name, _)| name == "802-11-wireless")
        .expect("wireless section");
    let wireless = dict_entries(wireless);
    assert!(wireless.contains(&("ssid".to_owned(), MessageItem::from(b"Office".as_slice()))));
    assert!(wireless.contains(&("hidden".to_owned(), MessageItem::Bool(true))));
}

#[test]
fn hidden_join_with_passphrase_adds_a_wpa_psk_section() {
    let settings =
        super::actions::hidden_wifi_settings(b"Office", Some("correct horse".to_owned()))
            .expect("secured settings");
    let security = security_entries(&settings);
    assert!(security.contains(&(
        "key-mgmt".to_owned(),
        MessageItem::Str("wpa-psk".to_owned())
    )));
    assert!(security.contains(&(
        "psk".to_owned(),
        MessageItem::Str("correct horse".to_owned())
    )));
}

#[test]
fn root_connectivity_portal_and_check_uri_are_parsed() {
    let item = dict_item(vec![
        ("Connectivity", MessageItem::UInt32(2)),
        (
            "ConnectivityCheckUri",
            MessageItem::Str("http://nmcheck.example/check".to_owned()),
        ),
    ]);
    let properties = super::reply::parse_property_dict(Some(&item)).expect("root properties");
    assert_eq!(properties.connectivity, Some(2));
    assert_eq!(
        properties.connectivity_check_uri.as_deref(),
        Some("http://nmcheck.example/check")
    );
}
