//! Policy for `wp_security_context_v1`, the protocol Flatpak and other sandboxes use to connect
//! their clients through a restricted listener socket.
//!
//! A client that arrived through a security context is sandboxed. It must not see privileged
//! globals (screencopy, layer shell, session lock, data control, virtual input, foreign toplevel,
//! output power, output management, dmabuf export). The reference is sway's `filter_global` in
//! `.vendor/sway/sway/server.c` (privileged list and the `security_context == NULL` rule) and
//! cosmic-comp's `client_has_no_security_context` in `.vendor/cosmic-epoch/cosmic-comp/src/state.rs`.
//!
//! The protocol wiring (the global filter, inserting the listener source into the event loop,
//! `delegate_security_context!`) lives in the compositor binary. These units decide, so they can be
//! tested without a display.

/// Interface name of the manager global. It must not be offered to sandboxed clients either,
/// otherwise a sandbox could create contexts of its own.
pub const SECURITY_CONTEXT_MANAGER_INTERFACE: &str = "wp_security_context_manager_v1";

/// Privileged global interfaces hidden from sandboxed clients.
pub const PRIVILEGED_INTERFACES: &[&str] = &[
    "zwlr_layer_shell_v1",
    "zwlr_screencopy_manager_v1",
    "ext_image_copy_capture_manager_v1",
    "zwlr_export_dmabuf_manager_v1",
    "zwlr_gamma_control_manager_v1",
    "zwlr_output_power_manager_v1",
    "zwlr_output_manager_v1",
    "ext_session_lock_manager_v1",
    "zwp_keyboard_shortcuts_inhibit_manager_v1",
    "zwp_virtual_keyboard_manager_v1",
    "zwlr_virtual_pointer_manager_v1",
    "zwp_input_method_manager_v2",
    "zwlr_data_control_manager_v1",
    "ext_data_control_manager_v1",
    "zwlr_foreign_toplevel_manager_v1",
    "ext_foreign_toplevel_list_v1",
];

/// Whether `interface` is a privileged global (exact match on the protocol interface name).
#[must_use]
pub fn is_privileged_interface(interface: &str) -> bool {
    PRIVILEGED_INTERFACES.contains(&interface)
}

/// Metadata a sandbox attached to its security context. Empty fields are `None`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SandboxInfo {
    pub engine: Option<String>,
    pub app_id: Option<String>,
    pub instance_id: Option<String>,
}

/// How a connected client arrived at the compositor.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ClientKind {
    /// Connected to the main socket.
    #[default]
    Unsandboxed,
    /// Connected through a security-context listener.
    Sandboxed(SandboxInfo),
}

/// Whether a client may bind or see `interface` in the global registry.
#[must_use]
pub fn may_see_global(client: &ClientKind, interface: &str) -> bool {
    match client {
        ClientKind::Unsandboxed => true,
        ClientKind::Sandboxed(_) => {
            interface != SECURITY_CONTEXT_MANAGER_INTERFACE && !is_privileged_interface(interface)
        }
    }
}

/// Whether the data-control globals (`ext-data-control-v1`, `wlr-data-control-v1`) are advertised
/// to `client`. Data control reads and writes every selection without focus, so it is hidden from
/// sandboxed clients and, while the session is locked, from everyone: a lock screen must not leave
/// a clipboard manager or a sniffer able to read the locked session's selections.
/// `session_locked` is read by the global filter at advertisement time, so a client that connects
/// during the lock sees no data-control global. Already-bound data-control objects are not revoked
/// by this filter; see `docs/fusion/hunks/security-context.md`.
#[must_use]
pub fn data_control_visible(client: &ClientKind, session_locked: bool) -> bool {
    !session_locked
        && may_see_global(client, "ext_data_control_manager_v1")
        && may_see_global(client, "zwlr_data_control_manager_v1")
}

/// Name of the sandbox engine Flatpak sends in `wp_security_context_v1.set_sandbox_engine`.
pub const FLATPAK_ENGINE: &str = "org.flatpak";

/// Builds the recorded sandbox metadata from the three strings a `wp_security_context_v1` request
/// sends. The protocol allows empty strings for "unknown"; those are stored as `None` so later
/// code never has to distinguish `""` from absence.
#[must_use]
pub fn sandbox_from_context(
    engine: Option<&str>,
    app_id: Option<&str>,
    instance_id: Option<&str>,
) -> SandboxInfo {
    let keep = |value: Option<&str>| value.filter(|text| !text.is_empty()).map(str::to_owned);
    SandboxInfo {
        engine: keep(engine),
        app_id: keep(app_id),
        instance_id: keep(instance_id),
    }
}

/// Whether the recorded sandbox is Flatpak (exact engine match, as Flatpak sends it).
#[must_use]
pub fn is_flatpak(info: &SandboxInfo) -> bool {
    info.engine.as_deref() == Some(FLATPAK_ENGINE)
}

/// Flatpak application id: at most 255 bytes, at least three dot-separated elements, each element
/// starting with an ASCII letter or `_` and then ASCII alphanumerics, `_` or `-`.
#[must_use]
pub fn is_valid_flatpak_app_id(app_id: &str) -> bool {
    if app_id.is_empty() || app_id.len() > 255 {
        return false;
    }
    let elements: Vec<&str> = app_id.split('.').collect();
    elements.len() >= 3 && elements.iter().all(|element| is_valid_element(element))
}

fn is_valid_element(element: &str) -> bool {
    let mut chars = element.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// Desktop file name that Flatpak exports for an app id (`<app-id>.desktop`).
#[must_use]
pub fn flatpak_desktop_file_name(app_id: &str) -> String {
    format!("{app_id}.desktop")
}

/// Desktop id a sandboxed client maps to, or `None` when it sent no usable app id.
#[must_use]
pub fn desktop_id_for_sandbox(info: &SandboxInfo) -> Option<String> {
    info.app_id
        .as_deref()
        .filter(|app_id| is_valid_flatpak_app_id(app_id))
        .map(flatpak_desktop_file_name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sandboxed() -> ClientKind {
        ClientKind::Sandboxed(SandboxInfo::default())
    }

    #[test]
    fn unsandboxed_clients_see_every_global() {
        for interface in PRIVILEGED_INTERFACES {
            assert!(may_see_global(&ClientKind::Unsandboxed, interface));
        }
        assert!(may_see_global(
            &ClientKind::Unsandboxed,
            SECURITY_CONTEXT_MANAGER_INTERFACE
        ));
    }

    #[test]
    fn sandboxed_clients_lose_privileged_globals() {
        for interface in PRIVILEGED_INTERFACES {
            assert!(!may_see_global(&sandboxed(), interface), "{interface}");
        }
    }

    #[test]
    fn sandboxed_clients_keep_ordinary_globals_and_hide_the_manager() {
        assert!(may_see_global(&sandboxed(), "wl_compositor"));
        assert!(may_see_global(&sandboxed(), "xdg_wm_base"));
        assert!(may_see_global(&sandboxed(), "wp_viewporter"));
        assert!(!may_see_global(
            &sandboxed(),
            SECURITY_CONTEXT_MANAGER_INTERFACE
        ));
    }

    #[test]
    fn privileged_match_is_exact_not_prefix() {
        assert!(!is_privileged_interface("zwlr_layer_shell"));
        assert!(!is_privileged_interface("zwlr_layer_shell_v1_extra"));
        assert!(is_privileged_interface("zwlr_layer_shell_v1"));
    }

    #[test]
    fn flatpak_app_id_rules() {
        assert!(is_valid_flatpak_app_id("org.gnome.Calculator"));
        assert!(is_valid_flatpak_app_id("org.example.my-app_2"));
        assert!(!is_valid_flatpak_app_id(""));
        assert!(!is_valid_flatpak_app_id("org.example"));
        assert!(!is_valid_flatpak_app_id("org..example.App"));
        assert!(!is_valid_flatpak_app_id("org.2example.App"));
        assert!(!is_valid_flatpak_app_id("org.example/App"));
        assert!(!is_valid_flatpak_app_id(&format!(
            "a.b.{}",
            "c".repeat(255)
        )));
    }

    #[test]
    fn desktop_id_comes_from_valid_app_id_only() {
        let good = SandboxInfo {
            app_id: Some("org.gnome.Calculator".to_owned()),
            ..SandboxInfo::default()
        };
        assert_eq!(
            desktop_id_for_sandbox(&good).as_deref(),
            Some("org.gnome.Calculator.desktop")
        );
        let bad = SandboxInfo {
            app_id: Some("../escape".to_owned()),
            ..SandboxInfo::default()
        };
        assert_eq!(desktop_id_for_sandbox(&bad), None);
        assert_eq!(desktop_id_for_sandbox(&SandboxInfo::default()), None);
    }

    #[test]
    fn data_control_hidden_from_sandbox_and_during_lock() {
        let open = ClientKind::Unsandboxed;
        assert!(data_control_visible(&open, false));
        assert!(
            !data_control_visible(&open, true),
            "locked session hides it"
        );
        assert!(!data_control_visible(&sandboxed(), false));
        assert!(!data_control_visible(&sandboxed(), true));
    }

    #[test]
    fn session_lock_and_output_power_follow_the_same_rule() {
        for interface in [
            "ext_session_lock_manager_v1",
            "zwlr_output_power_manager_v1",
            "zwlr_gamma_control_manager_v1",
            "zwlr_screencopy_manager_v1",
            "zwlr_foreign_toplevel_manager_v1",
        ] {
            assert!(may_see_global(&ClientKind::Unsandboxed, interface));
            assert!(!may_see_global(&sandboxed(), interface), "{interface}");
        }
    }

    #[test]
    fn context_metadata_keeps_flatpak_engine_and_app_id() {
        let info = sandbox_from_context(
            Some("org.flatpak"),
            Some("org.gnome.Calculator"),
            Some("12345"),
        );
        assert!(is_flatpak(&info));
        assert_eq!(info.app_id.as_deref(), Some("org.gnome.Calculator"));
        assert_eq!(info.instance_id.as_deref(), Some("12345"));
        assert_eq!(
            desktop_id_for_sandbox(&info).as_deref(),
            Some("org.gnome.Calculator.desktop")
        );
    }

    #[test]
    fn empty_context_strings_are_unknown_not_values() {
        let info = sandbox_from_context(Some(""), Some(""), None);
        assert_eq!(info, SandboxInfo::default());
        assert!(!is_flatpak(&info));
        assert!(!is_flatpak(&sandbox_from_context(
            Some("org.flatpak.other"),
            None,
            None
        )));
    }
}
