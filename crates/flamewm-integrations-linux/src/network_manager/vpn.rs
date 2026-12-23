//! `NetworkManager` VPN profile lookup (`net-vpn-lookup`, slice 1 of `docs/backlog/network.md`).
//!
//! Pure message builder and reply parser for `Settings.GetConnectionByUuid`, which resolves a
//! profile UUID to its settings object path. No bus I/O, no event source, no UI: nothing in
//! `NetworkManagerProvider` sends these yet. Activation and deactivation are later slices.

use dbus::arg::messageitem::MessageItem;
use dbus::{Message, MessageType};
use flamewm_api::{FlameError, FlameResult};

use super::{NETWORK_MANAGER_SERVICE, PROPERTIES_INTERFACE};

const SETTINGS_PATH: &str = "/org/freedesktop/NetworkManager/Settings";
const SETTINGS_INTERFACE: &str = "org.freedesktop.NetworkManager.Settings";
const GET_CONNECTION_BY_UUID: &str = "GetConnectionByUuid";

/// True for the canonical 8-4-4-4-12 hex form that `NetworkManager` uses for profile UUIDs.
#[must_use]
pub fn is_connection_uuid(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

/// `GetConnectionByUuid(s) -> o` on the `NetworkManager` settings object. Rejects malformed UUIDs
/// before any message is built, so a bad profile id never reaches the bus.
pub fn get_connection_by_uuid_message(uuid: &str) -> FlameResult<Message> {
    if !is_connection_uuid(uuid) {
        return Err(FlameError::invalid("network manager connection uuid"));
    }
    let mut message = Message::new_method_call(
        NETWORK_MANAGER_SERVICE,
        SETTINGS_PATH,
        SETTINGS_INTERFACE,
        GET_CONNECTION_BY_UUID,
    )
    .map_err(|error| FlameError::invalid(format!("network manager message: {error}")))?;
    message.append_items(&[MessageItem::Str(uuid.to_owned())]);
    Ok(message)
}

/// Settings object path from a `GetConnectionByUuid` reply. Pure. Error replies and any reply
/// that is not exactly one object path are rejected.
pub fn parse_connection_by_uuid_reply(reply: &Message) -> FlameResult<String> {
    if reply.msg_type() != MessageType::MethodReturn {
        return Err(FlameError::invalid(
            "network manager connection lookup reply",
        ));
    }
    single_object_path(
        &reply.get_items(),
        "network manager connection lookup reply",
    )
}

/// The one object path in a reply body. Used by the reactor, which holds reply items, not messages.
pub(super) fn single_object_path(items: &[MessageItem], context: &str) -> FlameResult<String> {
    match items {
        [MessageItem::ObjectPath(path)] => Ok(path.to_string()),
        _ => Err(FlameError::invalid(context)),
    }
}

const ROOT_PATH: &str = "/org/freedesktop/NetworkManager";
const ROOT_INTERFACE: &str = "org.freedesktop.NetworkManager";
const ACTIVATE_CONNECTION: &str = "ActivateConnection";
/// `/` is the `NetworkManager` wildcard for "no device" and "no specific object", as VPN profiles need.
const NO_OBJECT_PATH: &str = "/";

/// `ActivateConnection(o connection, o device, o specific_object) -> o active_connection` for a
/// VPN profile. Takes a settings path from `GetConnectionByUuid`, so it must sit under the
/// settings object. Device and specific object are both `/`: VPN profiles bind to no device.
pub fn activate_vpn_message(profile_path: &str) -> FlameResult<Message> {
    let profile = dbus::Path::new(profile_path.to_owned())
        .map_err(|error| FlameError::invalid(format!("network manager profile path: {error}")))?;
    if !profile_path.starts_with(&format!("{SETTINGS_PATH}/")) {
        return Err(FlameError::invalid("network manager profile path"));
    }
    let no_object = dbus::Path::new(NO_OBJECT_PATH.to_owned())
        .map_err(|error| FlameError::invalid(format!("network manager message: {error}")))?;
    let mut message = Message::new_method_call(
        NETWORK_MANAGER_SERVICE,
        ROOT_PATH,
        ROOT_INTERFACE,
        ACTIVATE_CONNECTION,
    )
    .map_err(|error| FlameError::invalid(format!("network manager message: {error}")))?;
    message.append_items(&[
        MessageItem::ObjectPath(profile),
        MessageItem::ObjectPath(no_object.clone()),
        MessageItem::ObjectPath(no_object),
    ]);
    Ok(message)
}

/// Active-connection path from an `ActivateConnection` reply. Pure. Error replies and any reply
/// that is not exactly one object path are rejected.
pub fn parse_activate_vpn_reply(reply: &Message) -> FlameResult<String> {
    if reply.msg_type() != MessageType::MethodReturn {
        return Err(FlameError::invalid("network manager activate reply"));
    }
    single_object_path(&reply.get_items(), "network manager activate reply")
}

const ACTIVE_CONNECTIONS: &str = "ActiveConnections";
const ACTIVE_CONNECTION_PREFIX: &str = "/org/freedesktop/NetworkManager/ActiveConnection/";
const ACTIVE_CONNECTION_INTERFACE: &str = "org.freedesktop.NetworkManager.Connection.Active";
const DEACTIVATE_CONNECTION: &str = "DeactivateConnection";
const PROPERTIES_GET: &str = "Get";

fn property_get_message(path: &str, interface: &str, name: &str) -> FlameResult<Message> {
    let mut message = Message::new_method_call(
        NETWORK_MANAGER_SERVICE,
        path,
        PROPERTIES_INTERFACE,
        PROPERTIES_GET,
    )
    .map_err(|error| FlameError::invalid(format!("network manager message: {error}")))?;
    message.append_items(&[
        MessageItem::Str(interface.to_owned()),
        MessageItem::Str(name.to_owned()),
    ]);
    Ok(message)
}

fn active_connection_path(path: &str) -> FlameResult<()> {
    if path.starts_with(ACTIVE_CONNECTION_PREFIX) {
        Ok(())
    } else {
        Err(FlameError::invalid(
            "network manager active connection path",
        ))
    }
}

/// `Properties.Get(root, ActiveConnections)`: the object paths of every active connection.
pub fn active_connections_message() -> FlameResult<Message> {
    property_get_message(ROOT_PATH, ROOT_INTERFACE, ACTIVE_CONNECTIONS)
}

/// Read the saved settings object behind a live connection.
pub(super) fn active_profile_message(active_path: &str) -> FlameResult<Message> {
    active_connection_path(active_path)?;
    property_get_message(active_path, ACTIVE_CONNECTION_INTERFACE, "Connection")
}

/// The Connection property is a variant containing an object path.
pub(super) fn active_profile_from_items(items: &[MessageItem]) -> FlameResult<String> {
    let [MessageItem::Variant(inner)] = items else {
        return Err(FlameError::invalid("network manager active profile reply"));
    };
    let MessageItem::ObjectPath(path) = inner.as_ref() else {
        return Err(FlameError::invalid("network manager active profile reply"));
    };
    let path = path.to_string();
    if !path.starts_with("/org/freedesktop/NetworkManager/Settings/") {
        return Err(FlameError::invalid("network manager active profile path"));
    }
    Ok(path)
}

/// `Properties.Get(active, Connection.Active, Uuid)` for one candidate active connection.
pub fn active_uuid_message(active_path: &str) -> FlameResult<Message> {
    active_connection_path(active_path)?;
    property_get_message(active_path, ACTIVE_CONNECTION_INTERFACE, "Uuid")
}

/// `DeactivateConnection(o active_connection)` on the root object. Rejects
/// anything outside the active-connection namespace.
pub fn deactivate_connection_message(active_path: &str) -> FlameResult<Message> {
    active_connection_path(active_path)?;
    let path = dbus::Path::new(active_path.to_owned()).map_err(|error| {
        FlameError::invalid(format!("network manager active connection path: {error}"))
    })?;
    let mut message = Message::new_method_call(
        NETWORK_MANAGER_SERVICE,
        ROOT_PATH,
        ROOT_INTERFACE,
        DEACTIVATE_CONNECTION,
    )
    .map_err(|error| FlameError::invalid(format!("network manager message: {error}")))?;
    message.append_items(&[MessageItem::ObjectPath(path)]);
    Ok(message)
}

/// Deactivate a VPN connection by its active object path.
pub fn deactivate_vpn_message(active_path: &str) -> FlameResult<Message> {
    deactivate_connection_message(active_path)
}

/// `DeactivateConnection` reply: success is an empty method return. Pure.
pub fn parse_deactivate_vpn_reply(reply: &Message) -> FlameResult<()> {
    if reply.msg_type() != MessageType::MethodReturn || !reply.get_items().is_empty() {
        return Err(FlameError::invalid("network manager deactivate reply"));
    }
    Ok(())
}

/// Active-connection paths from an `ActiveConnections` property reply (`v` holding `ao`). Reactor
/// helper over reply items.
pub(super) fn active_paths_from_items(
    items: &[MessageItem],
    context: &str,
) -> FlameResult<Vec<String>> {
    let [MessageItem::Variant(inner)] = items else {
        return Err(FlameError::invalid(context));
    };
    let MessageItem::Array(list) = inner.as_ref() else {
        return Err(FlameError::invalid(context));
    };
    list.iter()
        .map(|item| match item {
            MessageItem::ObjectPath(path) => Ok(path.to_string()),
            _ => Err(FlameError::invalid(context)),
        })
        .collect()
}

/// UUID string from a `Connection.Active.Uuid` property reply (`v` holding `s`). Reactor helper.
pub(super) fn active_uuid_from_items(items: &[MessageItem], context: &str) -> FlameResult<String> {
    match items {
        [MessageItem::Variant(inner)] => match inner.as_ref() {
            MessageItem::Str(uuid) => Ok(uuid.clone()),
            _ => Err(FlameError::invalid(context)),
        },
        _ => Err(FlameError::invalid(context)),
    }
}

/// A `VPN` or `WireGuard` profile row: `id` and `uuid` from its `connection` settings section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VpnProfile {
    pub id: String,
    pub uuid: String,
}

fn settings_field<'a>(
    entries: &'a [(MessageItem, MessageItem)],
    key: &str,
) -> Option<&'a MessageItem> {
    entries.iter().find_map(|(name, value)| match name {
        MessageItem::Str(text) if text == key => Some(value),
        _ => None,
    })
}

fn unwrap_variant_ref(item: &MessageItem) -> &MessageItem {
    match item {
        MessageItem::Variant(inner) => inner.as_ref(),
        other => other,
    }
}

fn settings_dict(item: &MessageItem) -> Option<Vec<(MessageItem, MessageItem)>> {
    match unwrap_variant_ref(item) {
        MessageItem::Dict(dict) => Some(dict.clone().into_vec()),
        _ => None,
    }
}

fn settings_text<'a>(entries: &'a [(MessageItem, MessageItem)], key: &str) -> Option<&'a str> {
    match unwrap_variant_ref(settings_field(entries, key)?) {
        MessageItem::Str(text) => Some(text.as_str()),
        _ => None,
    }
}

/// Pure: a `VPN` or `WireGuard` profile from one `GetSettings` reply (`a{sa{sv}}`). Returns `None`
/// for any other profile type and for any reply that is not that shape, so ordinary Wi-Fi and
/// wired profiles are skipped rather than failing the reply.
#[must_use]
pub fn parse_vpn_profile(item: Option<&MessageItem>) -> Option<VpnProfile> {
    let sections = settings_dict(item?)?;
    let connection = settings_dict(settings_field(&sections, "connection")?)?;
    let kind = settings_text(&connection, "type")?;
    if kind != "vpn" && kind != "wireguard" {
        return None;
    }
    let uuid = settings_text(&connection, "uuid")?;
    if !is_connection_uuid(uuid) {
        return None;
    }
    Some(VpnProfile {
        id: settings_text(&connection, "id")?.to_owned(),
        uuid: uuid.to_owned(),
    })
}

#[cfg(test)]
mod profile_tests {
    use super::*;

    fn text(value: &str) -> MessageItem {
        MessageItem::Variant(Box::new(MessageItem::Str(value.to_owned())))
    }

    fn settings(kind: &str, id: &str, uuid: &str) -> MessageItem {
        let connection = MessageItem::new_dict(vec![
            (MessageItem::Str("type".to_owned()), text(kind)),
            (MessageItem::Str("id".to_owned()), text(id)),
            (MessageItem::Str("uuid".to_owned()), text(uuid)),
        ])
        .expect("dict");
        MessageItem::new_dict(vec![(
            MessageItem::Str("connection".to_owned()),
            MessageItem::Variant(Box::new(connection)),
        )])
        .expect("dict")
    }

    const UUID: &str = "3f1c2d4e-5a6b-4c7d-8e9f-0a1b2c3d4e5f";

    #[test]
    fn vpn_and_wireguard_profiles_are_listed_with_id_and_uuid() {
        let vpn = settings("vpn", "Office", UUID);
        assert_eq!(
            parse_vpn_profile(Some(&vpn)),
            Some(VpnProfile {
                id: "Office".to_owned(),
                uuid: UUID.to_owned(),
            })
        );
        let wg = settings("wireguard", "Home WG", UUID);
        assert!(parse_vpn_profile(Some(&wg)).is_some());
    }

    #[test]
    fn wifi_wired_and_malformed_profiles_are_skipped() {
        assert_eq!(
            parse_vpn_profile(Some(&settings("802-11-wireless", "Cafe", UUID))),
            None
        );
        assert_eq!(
            parse_vpn_profile(Some(&settings("802-3-ethernet", "Wired", UUID))),
            None
        );
        assert_eq!(
            parse_vpn_profile(Some(&settings("vpn", "Bad", "not-a-uuid"))),
            None
        );
        assert_eq!(
            parse_vpn_profile(Some(&MessageItem::Str("x".to_owned()))),
            None
        );
        assert_eq!(parse_vpn_profile(None), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dbus::strings::{ErrorName, Path};
    use std::ffi::CString;

    const UUID: &str = "3f1c2d4e-5a6b-4c7d-8e9f-0a1b2c3d4e5f";
    const PROFILE_PATH: &str = "/org/freedesktop/NetworkManager/Settings/7";
    const ACTIVE_PATH: &str = "/org/freedesktop/NetworkManager/ActiveConnection/3";

    #[test]
    fn active_profile_reads_connection_property_and_validates_settings_path() {
        let message = active_profile_message(ACTIVE_PATH).expect("active path");
        assert_eq!(message.path().as_deref(), Some(ACTIVE_PATH));
        assert_eq!(message.member().as_deref(), Some("Get"));
        assert_eq!(
            message.get_items(),
            vec![
                MessageItem::Str(ACTIVE_CONNECTION_INTERFACE.to_owned()),
                MessageItem::Str("Connection".to_owned()),
            ]
        );
        assert!(active_profile_message(PROFILE_PATH).is_err());
        let path = |value: &str| {
            MessageItem::Variant(Box::new(MessageItem::ObjectPath(
                Path::new(value.to_owned()).expect("valid object path"),
            )))
        };
        assert_eq!(
            active_profile_from_items(&[path(PROFILE_PATH)]).unwrap(),
            PROFILE_PATH
        );
        assert!(active_profile_from_items(&[path(ACTIVE_PATH)]).is_err());
        assert!(active_profile_from_items(&[path("/")]).is_err());
        assert!(active_profile_from_items(&[]).is_err());
        assert!(active_profile_from_items(&[MessageItem::Str(PROFILE_PATH.to_owned())]).is_err());
    }

    #[test]
    fn activate_message_passes_profile_with_wildcard_device_and_object() {
        let message = activate_vpn_message(PROFILE_PATH).expect("settings path");
        assert_eq!(
            message.destination().as_deref(),
            Some(NETWORK_MANAGER_SERVICE)
        );
        assert_eq!(message.path().as_deref(), Some(ROOT_PATH));
        assert_eq!(message.interface().as_deref(), Some(ROOT_INTERFACE));
        assert_eq!(message.member().as_deref(), Some(ACTIVATE_CONNECTION));
        let root = Path::new(NO_OBJECT_PATH.to_owned()).expect("path");
        assert_eq!(
            message.get_items(),
            vec![
                MessageItem::ObjectPath(Path::new(PROFILE_PATH.to_owned()).expect("path")),
                MessageItem::ObjectPath(root.clone()),
                MessageItem::ObjectPath(root),
            ]
        );
    }

    #[test]
    fn activate_message_rejects_paths_outside_settings_or_malformed() {
        assert!(activate_vpn_message(ROOT_PATH).is_err());
        assert!(
            activate_vpn_message("/org/freedesktop/NetworkManager/ActiveConnection/3").is_err()
        );
        assert!(activate_vpn_message(UUID).is_err());
        assert!(activate_vpn_message("").is_err());
    }

    #[test]
    fn activate_reply_parser_returns_active_connection_path() {
        let mut call = activate_vpn_message(PROFILE_PATH).expect("settings path");
        call.set_serial(1);
        let mut reply = call.method_return();
        reply.append_items(&[MessageItem::ObjectPath(
            Path::new(ACTIVE_PATH.to_owned()).expect("path"),
        )]);
        assert_eq!(parse_activate_vpn_reply(&reply).as_deref(), Ok(ACTIVE_PATH));
    }

    #[test]
    fn lookup_items_feed_activate_message_for_the_resolved_profile() {
        let items = [MessageItem::ObjectPath(
            Path::new(PROFILE_PATH.to_owned()).expect("path"),
        )];
        let profile = single_object_path(&items, "lookup").expect("one object path");
        let message = activate_vpn_message(&profile).expect("settings path");
        assert_eq!(message.member().as_deref(), Some(ACTIVATE_CONNECTION));
        assert!(
            single_object_path(&[MessageItem::Str(PROFILE_PATH.to_owned())], "lookup").is_err()
        );
        assert!(single_object_path(&[], "lookup").is_err());
    }

    #[test]
    fn activate_reply_parser_rejects_error_and_wrong_shape() {
        let mut call = activate_vpn_message(PROFILE_PATH).expect("settings path");
        call.set_serial(1);
        let name =
            ErrorName::new("org.freedesktop.NetworkManager.UnknownConnection").expect("error name");
        let text = CString::new("no such profile").expect("cstring");
        assert!(parse_activate_vpn_reply(&call.error(&name, &text)).is_err());
        assert!(parse_activate_vpn_reply(&call.method_return()).is_err());
        let mut wrong = call.method_return();
        wrong.append_items(&[MessageItem::Str(ACTIVE_PATH.to_owned())]);
        assert!(parse_activate_vpn_reply(&wrong).is_err());
    }

    /// Replies need a non-zero serial on the call, as on the wire; libdbus aborts otherwise.
    fn sent_call() -> Message {
        let mut call = get_connection_by_uuid_message(UUID).expect("valid uuid");
        call.set_serial(1);
        call
    }

    #[test]
    fn uuid_check_accepts_canonical_form_only() {
        assert!(is_connection_uuid(UUID));
        assert!(!is_connection_uuid(""));
        assert!(!is_connection_uuid("3f1c2d4e5a6b4c7d8e9f0a1b2c3d4e5f"));
        assert!(!is_connection_uuid("3f1c2d4e-5a6b-4c7d-8e9f-0a1b2c3d4e5g"));
        assert!(!is_connection_uuid("3f1c2d4e-5a6b-4c7d-8e9f-0a1b2c3d4e5f0"));
        assert!(!is_connection_uuid(
            "/org/freedesktop/NetworkManager/Settings/7"
        ));
    }

    #[test]
    fn lookup_message_targets_settings_with_uuid_argument() {
        let message = get_connection_by_uuid_message(UUID).expect("valid uuid");
        assert_eq!(
            message.destination().as_deref(),
            Some(NETWORK_MANAGER_SERVICE)
        );
        assert_eq!(message.path().as_deref(), Some(SETTINGS_PATH));
        assert_eq!(message.interface().as_deref(), Some(SETTINGS_INTERFACE));
        assert_eq!(message.member().as_deref(), Some(GET_CONNECTION_BY_UUID));
        assert_eq!(message.get_items(), vec![MessageItem::Str(UUID.to_owned())]);
    }

    #[test]
    fn lookup_message_rejects_malformed_uuid_before_building() {
        assert!(get_connection_by_uuid_message("not-a-uuid").is_err());
    }

    #[test]
    fn reply_parser_returns_settings_path() {
        let call = sent_call();
        let mut reply = call.method_return();
        reply.append_items(&[MessageItem::ObjectPath(
            Path::new(PROFILE_PATH.to_owned()).expect("path"),
        )]);
        assert_eq!(
            parse_connection_by_uuid_reply(&reply).as_deref(),
            Ok(PROFILE_PATH)
        );
    }

    #[test]
    fn reply_parser_rejects_error_and_wrong_shape() {
        let call = sent_call();
        let name = ErrorName::new("org.freedesktop.NetworkManager.Settings.InvalidConnection")
            .expect("error name");
        let text = CString::new("no such profile").expect("cstring");
        let error = call.error(&name, &text);
        assert!(parse_connection_by_uuid_reply(&error).is_err());

        let empty = call.method_return();
        assert!(parse_connection_by_uuid_reply(&empty).is_err());

        let mut wrong = call.method_return();
        wrong.append_items(&[MessageItem::Str(PROFILE_PATH.to_owned())]);
        assert!(parse_connection_by_uuid_reply(&wrong).is_err());
    }

    fn variant(item: MessageItem) -> MessageItem {
        MessageItem::Variant(Box::new(item))
    }

    #[test]
    fn deactivate_message_targets_root_with_active_path() {
        let message = deactivate_connection_message(ACTIVE_PATH).expect("active path");
        assert_eq!(
            message.destination().as_deref(),
            Some(NETWORK_MANAGER_SERVICE)
        );
        assert_eq!(message.path().as_deref(), Some(ROOT_PATH));
        assert_eq!(message.interface().as_deref(), Some(ROOT_INTERFACE));
        assert_eq!(message.member().as_deref(), Some(DEACTIVATE_CONNECTION));
        assert_eq!(
            message.get_items(),
            vec![MessageItem::ObjectPath(
                Path::new(ACTIVE_PATH.to_owned()).expect("path")
            )]
        );
    }

    #[test]
    fn deactivate_message_rejects_profile_root_uuid_and_empty_paths() {
        assert!(deactivate_connection_message(PROFILE_PATH).is_err());
        assert!(deactivate_connection_message(ROOT_PATH).is_err());
        assert!(deactivate_connection_message(UUID).is_err());
        assert!(deactivate_connection_message("").is_err());
    }

    #[test]
    fn active_lookup_messages_read_root_list_then_candidate_uuid() {
        let list = active_connections_message().expect("root list");
        assert_eq!(list.path().as_deref(), Some(ROOT_PATH));
        assert_eq!(list.interface().as_deref(), Some(PROPERTIES_INTERFACE));
        assert_eq!(list.member().as_deref(), Some(PROPERTIES_GET));
        assert_eq!(
            list.get_items(),
            vec![
                MessageItem::Str(ROOT_INTERFACE.to_owned()),
                MessageItem::Str(ACTIVE_CONNECTIONS.to_owned()),
            ]
        );
        let uuid = active_uuid_message(ACTIVE_PATH).expect("active path");
        assert_eq!(uuid.path().as_deref(), Some(ACTIVE_PATH));
        assert_eq!(
            uuid.get_items(),
            vec![
                MessageItem::Str(ACTIVE_CONNECTION_INTERFACE.to_owned()),
                MessageItem::Str("Uuid".to_owned()),
            ]
        );
        assert!(active_uuid_message(PROFILE_PATH).is_err());
    }

    #[test]
    fn active_list_reader_takes_variant_array_of_active_paths() {
        let paths = MessageItem::new_array(vec![MessageItem::ObjectPath(
            Path::new(ACTIVE_PATH.to_owned()).expect("path"),
        )])
        .expect("non-empty array");
        let reply = [variant(paths)];
        assert_eq!(
            active_paths_from_items(&reply, "lookup").expect("paths"),
            vec![ACTIVE_PATH.to_owned()]
        );
        assert!(active_paths_from_items(&[], "lookup").is_err());
        let not_array = [variant(MessageItem::Str(ACTIVE_PATH.to_owned()))];
        assert!(active_paths_from_items(&not_array, "lookup").is_err());
    }

    #[test]
    fn active_uuid_reader_takes_variant_string_only() {
        let reply = [variant(MessageItem::Str(UUID.to_owned()))];
        assert_eq!(
            active_uuid_from_items(&reply, "uuid").expect("string"),
            UUID
        );
        assert!(active_uuid_from_items(&[MessageItem::Str(UUID.to_owned())], "uuid").is_err());
        assert!(active_uuid_from_items(&[], "uuid").is_err());
    }

    #[test]
    fn deactivate_reply_parser_accepts_empty_return_only() {
        let mut call = deactivate_connection_message(ACTIVE_PATH).expect("active path");
        call.set_serial(1);
        assert!(parse_deactivate_vpn_reply(&call.method_return()).is_ok());
        let mut wrong = call.method_return();
        wrong.append_items(&[MessageItem::Str(ACTIVE_PATH.to_owned())]);
        assert!(parse_deactivate_vpn_reply(&wrong).is_err());
        let name =
            ErrorName::new("org.freedesktop.NetworkManager.UnknownConnection").expect("error name");
        let text = CString::new("not active").expect("cstring");
        assert!(parse_deactivate_vpn_reply(&call.error(&name, &text)).is_err());
    }
}
