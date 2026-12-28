use std::collections::BTreeSet;

use flamewm_api::system::{
    NetworkAccessPointSnapshot, NetworkKind, NetworkSecretRequestSnapshot, NetworkSecurity,
    NetworkSnapshot, ServiceAvailability,
};
use flamewm_api::{ErrorCode, FlameError, FlameResult};

use crate::backoff::next_reconnect_delay_ms;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessPoint {
    pub path: String,
    /// Object path of the wireless device that reported this access point.
    pub device_path: String,
    /// Interface name of the reporting device; empty when unknown.
    pub interface: String,
    pub ssid: String,
    /// Raw SSID bytes: identity, never rendered directly.
    pub ssid_bytes: Vec<u8>,
    pub strength_percent: u8,
    pub secured: bool,
    pub security: NetworkSecurity,
    pub known: bool,
    pub profile_path: String,
}

/// True when a saved-profile security can authenticate against an access-point security.
///
/// `NetworkManager` reports transition-mode access points with several key-management suites,
/// so WPA2-PSK and WPA3-SAE are one family. An unknown side only matches when the other side is
/// secured: an open profile never matches a secured access point or the reverse.
#[must_use]
pub const fn security_compatible(profile: NetworkSecurity, access_point: NetworkSecurity) -> bool {
    match (profile, access_point) {
        (NetworkSecurity::Open, NetworkSecurity::Open)
        // A WPA2-PSK profile can use a WPA2/WPA3 transition AP, which advertises SAE.
        | (NetworkSecurity::WpaPsk, NetworkSecurity::WpaPsk | NetworkSecurity::Sae)
        | (NetworkSecurity::Sae, NetworkSecurity::Sae)
        | (NetworkSecurity::WpaEap, NetworkSecurity::WpaEap)
        | (NetworkSecurity::Owe, NetworkSecurity::Owe)
        | (NetworkSecurity::Enterprise192, NetworkSecurity::Enterprise192) => true,
        (NetworkSecurity::Unknown, access_point) => access_point.is_secured(),
        (profile, NetworkSecurity::Unknown) => profile.is_secured(),
        _ => false,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NetworkStatus {
    pub snapshot: NetworkSnapshot,
    pub active_path: String,
    pub visible_access_points: Vec<AccessPoint>,
    pub networking_enabled: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub enum NetworkIntent {
    SetWifiEnabled(bool),
    ConnectKnown {
        access_point_path: String,
    },
    RequestSecret {
        request_id: u64,
        access_point_path: String,
    },
    SubmitSecret {
        request_id: u64,
        secret: String,
    },
    CancelSecret {
        request_id: u64,
    },
    ConnectOpen {
        access_point_path: String,
    },
    /// Join a network that does not broadcast its SSID. `ssid` holds validated raw bytes.
    JoinHidden {
        ssid: Vec<u8>,
        secret: Option<String>,
    },
    Disconnect,
    Scan,
}

/// Longest SSID in bytes that 802.11 allows.
pub const MAX_SSID_BYTES: usize = 32;
/// WPA-PSK passphrase bounds in bytes; a 64-digit hex key is the other accepted form.
pub const MIN_PSK_PASSPHRASE_BYTES: usize = 8;
pub const MAX_PSK_PASSPHRASE_BYTES: usize = 63;
const PSK_HEX_KEY_BYTES: usize = 64;
/// Longest captive-portal URL accepted from `NetworkManager`.
pub const MAX_CAPTIVE_PORTAL_URL_BYTES: usize = 2048;

/// Raw SSID bytes for a hidden network name: 1 to 32 bytes.
pub fn hidden_ssid_bytes(ssid: &str) -> FlameResult<Vec<u8>> {
    if ssid.is_empty() || ssid.len() > MAX_SSID_BYTES {
        return Err(FlameError::new(
            ErrorCode::InvalidArgument,
            "hidden network name must be 1 to 32 bytes",
        ));
    }
    Ok(ssid.as_bytes().to_vec())
}

/// Accepts a WPA-PSK passphrase of 8 to 63 bytes, or a 64-digit hexadecimal key.
pub fn validate_wpa_psk(secret: &str) -> FlameResult<()> {
    let len = secret.len();
    let passphrase = (MIN_PSK_PASSPHRASE_BYTES..=MAX_PSK_PASSPHRASE_BYTES).contains(&len);
    let hex_key = len == PSK_HEX_KEY_BYTES && secret.bytes().all(|byte| byte.is_ascii_hexdigit());
    if passphrase || hex_key {
        Ok(())
    } else {
        Err(FlameError::new(
            ErrorCode::InvalidArgument,
            "Wi-Fi password must be 8 to 63 characters or a 64-digit hex key",
        ))
    }
}

/// The URL to open for a captive portal, or `None` when the value is not a safe `http`/`https`
/// URL. Only printable ASCII without spaces passes, so no control byte or whitespace reaches a
/// launcher. The URL is passed as one argument and never through a shell.
#[must_use]
pub fn captive_portal_open_url(uri: &str) -> Option<String> {
    if uri.len() > MAX_CAPTIVE_PORTAL_URL_BYTES {
        return None;
    }
    let rest = uri
        .strip_prefix("https://")
        .or_else(|| uri.strip_prefix("http://"))?;
    let usable = !rest.is_empty() && uri.bytes().all(|byte| byte.is_ascii_graphic());
    usable.then(|| uri.to_owned())
}

impl core::fmt::Debug for NetworkIntent {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::SetWifiEnabled(enabled) => {
                f.debug_tuple("SetWifiEnabled").field(enabled).finish()
            }
            Self::ConnectKnown { access_point_path } => f
                .debug_struct("ConnectKnown")
                .field("access_point_path", access_point_path)
                .finish(),
            Self::RequestSecret {
                request_id,
                access_point_path,
            } => f
                .debug_struct("RequestSecret")
                .field("request_id", request_id)
                .field("access_point_path", access_point_path)
                .finish(),
            Self::SubmitSecret { request_id, .. } => f
                .debug_struct("SubmitSecret")
                .field("request_id", request_id)
                .field("secret", &"<redacted>")
                .finish(),
            Self::CancelSecret { request_id } => f
                .debug_struct("CancelSecret")
                .field("request_id", request_id)
                .finish(),
            Self::ConnectOpen { access_point_path } => f
                .debug_struct("ConnectOpen")
                .field("access_point_path", access_point_path)
                .finish(),
            Self::JoinHidden { ssid, secret } => f
                .debug_struct("JoinHidden")
                .field("ssid_len", &ssid.len())
                .field("secret", &secret.as_ref().map(|_| "<redacted>"))
                .finish(),
            Self::Disconnect => f.write_str("Disconnect"),
            Self::Scan => f.write_str("Scan"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackoffConfig {
    pub initial_ms: u64,
    pub maximum_ms: u64,
    pub maximum_attempts: u8,
}

impl Default for BackoffConfig {
    fn default() -> Self {
        Self {
            initial_ms: 250,
            maximum_ms: 8_000,
            maximum_attempts: 8,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NetworkController {
    generation: u64,
    status: NetworkStatus,
    available: bool,
    reconnect_attempts: u8,
    reconnect_pending: bool,
    backoff: BackoffConfig,
    ap_refresh_pending: bool,
    known_profiles: BTreeSet<String>,
    pending_secret: Option<NetworkSecretRequestSnapshot>,
    next_secret_request_id: u64,
}

impl NetworkController {
    #[must_use]
    pub const fn generation(&self) -> u64 {
        self.generation
    }

    #[must_use]
    pub const fn is_available(&self) -> bool {
        self.available
    }

    #[must_use]
    pub fn status(&self) -> &NetworkStatus {
        &self.status
    }

    /// Produce the complete shell-facing snapshot without exposing `NetworkManager` adapter state.
    #[must_use]
    pub fn snapshot(&self) -> NetworkSnapshot {
        let mut snapshot = self.status.snapshot.clone();
        snapshot.generation = self.generation;
        snapshot.networking_enabled = self.status.networking_enabled;
        snapshot.active_path.clone_from(&self.status.active_path);
        snapshot.access_points = self
            .status
            .visible_access_points
            .iter()
            .map(|ap| NetworkAccessPointSnapshot {
                path: ap.path.clone(),
                device_path: ap.device_path.clone(),
                interface: ap.interface.clone(),
                ssid: ap.ssid.clone(),
                ssid_bytes: ap.ssid_bytes.clone(),
                strength_percent: ap.strength_percent.min(100),
                secured: ap.secured,
                security: ap.security,
                known: ap.known,
                profile_path: ap.profile_path.clone(),
            })
            .collect();
        snapshot.pending_secret.clone_from(&self.pending_secret);
        snapshot
    }

    pub fn service_appeared(&mut self) {
        self.generation = self.generation.saturating_add(1).max(1);
        self.available = true;
        self.reconnect_attempts = 0;
        self.reconnect_pending = false;
        self.status.snapshot.availability = ServiceAvailability::Available;
        self.status.snapshot.generation = self.generation;
    }

    pub fn service_vanished(&mut self) {
        self.generation = self.generation.saturating_add(1).max(1);
        self.available = false;
        self.status = NetworkStatus {
            snapshot: NetworkSnapshot {
                availability: ServiceAvailability::Unavailable,
                generation: self.generation,
                kind: NetworkKind::Unavailable,
                ..NetworkSnapshot::default()
            },
            ..NetworkStatus::default()
        };
        self.known_profiles.clear();
        self.pending_secret = None;
        self.ap_refresh_pending = false;
        self.reconnect_pending = self.reconnect_attempts < self.backoff.maximum_attempts;
    }

    pub fn inject_status(&mut self, mut status: NetworkStatus, captured_generation: u64) -> bool {
        if captured_generation != self.generation {
            return false;
        }
        status.snapshot.generation = self.generation;
        status.snapshot.strength_percent = status.snapshot.strength_percent.min(100);
        self.known_profiles.clear();
        for ap in &mut status.visible_access_points {
            ap.strength_percent = ap.strength_percent.min(100);
            if ap.known {
                self.known_profiles.insert(ap.path.clone());
            }
        }
        self.status = status;
        true
    }

    pub fn request_set_wifi_enabled(&self, enabled: bool) -> FlameResult<NetworkIntent> {
        self.ensure_available()?;
        Ok(NetworkIntent::SetWifiEnabled(enabled))
    }

    pub fn request_connect_known(
        &self,
        access_point_path: &str,
        caller_generation: u64,
    ) -> FlameResult<NetworkIntent> {
        self.validate_generation(caller_generation)?;
        self.ensure_available()?;
        if access_point_path.is_empty() || !self.known_profiles.contains(access_point_path) {
            return Err(FlameError::new(
                ErrorCode::NotFound,
                "saved NetworkManager access point was not found",
            ));
        }
        Ok(NetworkIntent::ConnectKnown {
            access_point_path: access_point_path.to_owned(),
        })
    }

    pub fn request_connect_wifi(
        &mut self,
        access_point_path: &str,
        caller_generation: u64,
    ) -> FlameResult<NetworkIntent> {
        self.validate_generation(caller_generation)?;
        self.ensure_available()?;
        let Some(ap) = self
            .status
            .visible_access_points
            .iter()
            .find(|ap| ap.path == access_point_path)
        else {
            return Err(FlameError::new(
                ErrorCode::NotFound,
                "NetworkManager access point was not found",
            ));
        };
        if !ap.secured || ap.known {
            return Err(FlameError::new(
                ErrorCode::InvalidArgument,
                "secure-new-network intent requires an unknown secured access point",
            ));
        }
        // 802.1X needs an identity and certificate, not the single pass-phrase this prompt
        // collects. Refusing here keeps the password box from opening for such a network.
        if matches!(
            ap.security,
            NetworkSecurity::WpaEap | NetworkSecurity::Enterprise192
        ) {
            return Err(FlameError::unsupported(
                "enterprise Wi-Fi (802.1X) is not supported",
            ));
        }
        Ok(NetworkIntent::RequestSecret {
            request_id: 0,
            access_point_path: access_point_path.to_owned(),
        })
    }

    /// Publish only metadata after `NetworkManager` asks its `SecretAgent` for credentials.
    pub fn request_secret_from_agent(
        &mut self,
        access_point_path: String,
    ) -> FlameResult<NetworkSecretRequestSnapshot> {
        self.request_secret_from_agent_with_retry(access_point_path, false)
    }

    pub fn request_secret_from_agent_with_retry(
        &mut self,
        access_point_path: String,
        authentication_retry: bool,
    ) -> FlameResult<NetworkSecretRequestSnapshot> {
        self.ensure_available()?;
        if access_point_path.is_empty()
            || !self
                .status
                .visible_access_points
                .iter()
                .any(|access_point| access_point.path == access_point_path)
        {
            return Err(FlameError::new(
                ErrorCode::NotFound,
                "NetworkManager access point was not found",
            ));
        }
        self.next_secret_request_id = self.next_secret_request_id.saturating_add(1).max(1);
        let request = NetworkSecretRequestSnapshot {
            request_id: self.next_secret_request_id,
            access_point_path,
            authentication_retry,
        };
        self.pending_secret = Some(request.clone());
        Ok(request)
    }

    pub fn request_submit_secret(
        &mut self,
        request_id: u64,
        caller_generation: u64,
        mut secret: String,
    ) -> FlameResult<NetworkIntent> {
        // A rejected submission never reaches its consumer, so the password is wiped here
        // rather than freed as plain text when this function returns the error.
        let checked = self
            .validate_generation(caller_generation)
            .and_then(|()| self.ensure_available())
            .and_then(|()| self.validate_secret_request(request_id));
        if let Err(error) = checked {
            flamewm_api::system::wipe_secret_string(&mut secret);
            return Err(error);
        }
        self.pending_secret = None;
        Ok(NetworkIntent::SubmitSecret { request_id, secret })
    }

    pub fn request_cancel_secret(
        &mut self,
        request_id: u64,
        caller_generation: u64,
    ) -> FlameResult<NetworkIntent> {
        self.validate_generation(caller_generation)?;
        self.ensure_available()?;
        self.validate_secret_request(request_id)?;
        self.pending_secret = None;
        Ok(NetworkIntent::CancelSecret { request_id })
    }

    pub fn cancel_secret_from_agent(&mut self) {
        self.pending_secret = None;
    }

    pub fn request_connect_open(
        &self,
        access_point_path: &str,
        caller_generation: u64,
    ) -> FlameResult<NetworkIntent> {
        self.validate_generation(caller_generation)?;
        self.ensure_available()?;
        let Some(ap) = self
            .status
            .visible_access_points
            .iter()
            .find(|ap| ap.path == access_point_path)
        else {
            return Err(FlameError::new(
                ErrorCode::NotFound,
                "NetworkManager access point was not found",
            ));
        };
        if ap.secured || ap.known {
            return Err(FlameError::new(
                ErrorCode::InvalidArgument,
                "open-network intent requires an unknown open access point",
            ));
        }
        Ok(NetworkIntent::ConnectOpen {
            access_point_path: access_point_path.to_owned(),
        })
    }

    /// Validates a hidden-network join. The SSID and secret are checked before any intent exists;
    /// a rejected secret is wiped here, as in [`Self::request_submit_secret`].
    pub fn request_join_hidden(
        &self,
        ssid: &str,
        mut secret: Option<String>,
        caller_generation: u64,
    ) -> FlameResult<NetworkIntent> {
        let checked = self
            .validate_generation(caller_generation)
            .and_then(|()| self.ensure_available())
            .and_then(|()| hidden_ssid_bytes(ssid))
            .and_then(|bytes| {
                let secret_ok = secret.as_deref().map_or(Ok(()), validate_wpa_psk);
                secret_ok.map(|()| bytes)
            });
        match checked {
            Ok(ssid) => Ok(NetworkIntent::JoinHidden { ssid, secret }),
            Err(error) => {
                if let Some(text) = secret.as_mut() {
                    flamewm_api::system::wipe_secret_string(text);
                }
                Err(error)
            }
        }
    }

    pub fn request_disconnect(&self, caller_generation: u64) -> FlameResult<NetworkIntent> {
        self.validate_generation(caller_generation)?;
        self.ensure_available()?;
        Ok(NetworkIntent::Disconnect)
    }

    pub fn request_scan(&mut self) -> FlameResult<Option<NetworkIntent>> {
        self.ensure_available()?;
        if self.ap_refresh_pending {
            return Ok(None);
        }
        self.ap_refresh_pending = true;
        Ok(Some(NetworkIntent::Scan))
    }

    pub fn complete_scan(&mut self, captured_generation: u64) -> bool {
        if captured_generation != self.generation {
            return false;
        }
        self.ap_refresh_pending = false;
        true
    }

    pub fn next_reconnect_delay_ms(&mut self) -> Option<u64> {
        next_reconnect_delay_ms(
            self.backoff.initial_ms,
            self.backoff.maximum_ms,
            self.backoff.maximum_attempts,
            &mut self.reconnect_attempts,
            &mut self.reconnect_pending,
        )
    }

    fn validate_generation(&self, caller_generation: u64) -> FlameResult<()> {
        if caller_generation == self.generation {
            Ok(())
        } else {
            Err(FlameError::new(
                ErrorCode::StaleRevision,
                "stale NetworkManager service generation",
            ))
        }
    }

    fn ensure_available(&self) -> FlameResult<()> {
        if self.available {
            Ok(())
        } else {
            Err(FlameError::new(
                ErrorCode::Unavailable,
                "NetworkManager is unavailable",
            ))
        }
    }

    fn validate_secret_request(&self, request_id: u64) -> FlameResult<()> {
        if self
            .pending_secret
            .as_ref()
            .is_some_and(|request| request.request_id == request_id)
        {
            Ok(())
        } else {
            Err(FlameError::new(
                ErrorCode::NotFound,
                "NetworkManager secret request was not found",
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owner_loss_clears_stale_paths_and_invalidates_callbacks() {
        let mut controller = NetworkController::default();
        controller.service_appeared();
        let generation = controller.generation();
        controller.service_vanished();
        assert!(!controller.inject_status(NetworkStatus::default(), generation));
    }

    #[test]
    fn protected_network_intent_never_contains_secret() {
        let intent = NetworkIntent::SubmitSecret {
            request_id: 1,
            secret: "not-for-logs".to_owned(),
        };
        assert!(!format!("{intent:?}").contains("not-for-logs"));
    }

    #[test]
    fn secret_metadata_is_published_only_after_agent_request() {
        let mut controller = NetworkController::default();
        controller.service_appeared();
        let generation = controller.generation();
        let _ = controller.inject_status(
            NetworkStatus {
                visible_access_points: vec![AccessPoint {
                    path: "/ap/secure".to_owned(),
                    device_path: "/nm/dev/0".to_owned(),
                    interface: "wlan0".to_owned(),
                    ssid: "Secure".to_owned(),
                    ssid_bytes: b"Secure".to_vec(),
                    strength_percent: 80,
                    secured: true,
                    security: NetworkSecurity::WpaPsk,
                    known: false,
                    profile_path: String::new(),
                }],
                ..NetworkStatus::default()
            },
            generation,
        );
        let _ = controller
            .request_connect_wifi("/ap/secure", generation)
            .expect("secure access point accepted");
        assert_eq!(controller.snapshot().pending_secret, None);
        assert_eq!(
            controller
                .request_secret_from_agent("/ap/secure".to_owned())
                .expect("agent request accepted"),
            NetworkSecretRequestSnapshot {
                request_id: 1,
                access_point_path: "/ap/secure".to_owned(),
                authentication_retry: false,
            }
        );
    }

    #[test]
    fn enterprise_access_point_opens_no_password_prompt() {
        for security in [NetworkSecurity::WpaEap, NetworkSecurity::Enterprise192] {
            let mut controller = NetworkController::default();
            controller.service_appeared();
            let generation = controller.generation();
            let _ = controller.inject_status(
                NetworkStatus {
                    visible_access_points: vec![AccessPoint {
                        path: "/ap/enterprise".to_owned(),
                        device_path: "/nm/dev/0".to_owned(),
                        interface: "wlan0".to_owned(),
                        ssid: "Corp".to_owned(),
                        ssid_bytes: b"Corp".to_vec(),
                        strength_percent: 70,
                        secured: true,
                        security,
                        known: false,
                        profile_path: String::new(),
                    }],
                    ..NetworkStatus::default()
                },
                generation,
            );
            let error = controller
                .request_connect_wifi("/ap/enterprise", generation)
                .expect_err("802.1X access point is refused");
            assert_eq!(error.code, ErrorCode::Unsupported);
            assert_eq!(error.message, "enterprise Wi-Fi (802.1X) is not supported");
            assert_eq!(controller.snapshot().pending_secret, None);
        }
    }

    #[test]
    fn rejected_secret_submission_is_refused_without_consuming_state() {
        let mut controller = NetworkController::default();
        controller.service_appeared();
        let generation = controller.generation();
        // No agent request is open, so the submission must be refused and no intent returned.
        assert!(
            controller
                .request_submit_secret(1, generation, "wrong-request".to_owned())
                .is_err()
        );
        // A stale generation is refused before any state is touched.
        assert!(
            controller
                .request_submit_secret(1, generation.wrapping_add(1), "stale".to_owned())
                .is_err()
        );
    }

    #[test]
    fn shell_snapshot_carries_visible_access_points_without_secrets() {
        let mut controller = NetworkController::default();
        controller.service_appeared();
        let generation = controller.generation();
        let _ = controller.inject_status(
            NetworkStatus {
                snapshot: NetworkSnapshot {
                    wifi_enabled: true,
                    ..NetworkSnapshot::default()
                },
                active_path: "/ap/1".to_owned(),
                visible_access_points: vec![AccessPoint {
                    path: "/ap/1".to_owned(),
                    device_path: "/nm/dev/0".to_owned(),
                    interface: "wlan0".to_owned(),
                    ssid: "FlameNet".to_owned(),
                    ssid_bytes: b"FlameNet".to_vec(),
                    strength_percent: 140,
                    secured: true,
                    security: NetworkSecurity::WpaPsk,
                    known: true,
                    profile_path: String::new(),
                }],
                networking_enabled: true,
            },
            generation,
        );
        assert_eq!(controller.snapshot().access_points[0].strength_percent, 100);
    }

    #[test]
    fn reconnect_attempts_are_bounded() {
        let mut controller = NetworkController::default();
        controller.service_vanished();
        let mut attempts = 0;
        while controller.next_reconnect_delay_ms().is_some() {
            attempts += 1;
        }
        assert_eq!(attempts, 8);
    }

    #[test]
    fn open_network_intent_accepts_only_unknown_open_access_points() {
        let mut controller = NetworkController::default();
        controller.service_appeared();
        let generation = controller.generation();
        let _ = controller.inject_status(
            NetworkStatus {
                visible_access_points: vec![AccessPoint {
                    path: "/ap/open".to_owned(),
                    device_path: "/nm/dev/0".to_owned(),
                    interface: "wlan0".to_owned(),
                    ssid: "Open".to_owned(),
                    ssid_bytes: b"Open".to_vec(),
                    strength_percent: 50,
                    secured: false,
                    security: NetworkSecurity::Open,
                    known: false,
                    profile_path: String::new(),
                }],
                ..NetworkStatus::default()
            },
            generation,
        );
        assert_eq!(
            controller.request_connect_open("/ap/open", generation),
            Ok(NetworkIntent::ConnectOpen {
                access_point_path: "/ap/open".to_owned(),
            })
        );
    }

    #[test]
    fn wrong_secret_request_id_leaves_pending_secret_for_retry() {
        let mut controller = NetworkController::default();
        controller.service_appeared();
        let generation = controller.generation();
        let _ = controller.inject_status(
            NetworkStatus {
                visible_access_points: vec![AccessPoint {
                    path: "/ap/secure".to_owned(),
                    device_path: "/nm/dev/0".to_owned(),
                    interface: "wlan0".to_owned(),
                    ssid: "Secure".to_owned(),
                    ssid_bytes: b"Secure".to_vec(),
                    strength_percent: 80,
                    secured: true,
                    security: NetworkSecurity::WpaPsk,
                    known: false,
                    profile_path: String::new(),
                }],
                ..NetworkStatus::default()
            },
            generation,
        );
        let _ = controller
            .request_connect_wifi("/ap/secure", generation)
            .expect("secure access point accepted");
        let request = controller
            .request_secret_from_agent("/ap/secure".to_owned())
            .expect("agent request accepted");
        assert!(
            controller
                .request_submit_secret(request.request_id + 1, generation, "wrong".to_owned())
                .is_err()
        );
        assert_eq!(controller.snapshot().pending_secret, Some(request.clone()));
        assert_eq!(
            controller.request_submit_secret(request.request_id, generation, "right".to_owned()),
            Ok(NetworkIntent::SubmitSecret {
                request_id: request.request_id,
                secret: "right".to_owned(),
            })
        );
        assert_eq!(controller.snapshot().pending_secret, None);
    }

    #[test]
    fn scan_error_completion_clears_pending_scan() {
        let mut controller = NetworkController::default();
        controller.service_appeared();
        let generation = controller.generation();
        assert!(matches!(
            controller.request_scan(),
            Ok(Some(NetworkIntent::Scan))
        ));
        assert!(
            matches!(controller.request_scan(), Ok(None)),
            "scan is pending"
        );
        // The adapter calls complete_scan on a Scan reply error.
        assert!(controller.complete_scan(generation));
        assert!(matches!(
            controller.request_scan(),
            Ok(Some(NetworkIntent::Scan))
        ));
    }

    #[test]
    fn stale_scan_completion_does_not_clear_new_generation_scan() {
        let mut controller = NetworkController::default();
        controller.service_appeared();
        let old_generation = controller.generation();
        assert!(matches!(
            controller.request_scan(),
            Ok(Some(NetworkIntent::Scan))
        ));

        controller.service_vanished();
        controller.service_appeared();
        let new_generation = controller.generation();
        assert!(matches!(
            controller.request_scan(),
            Ok(Some(NetworkIntent::Scan))
        ));

        assert!(!controller.complete_scan(old_generation));
        assert!(matches!(controller.request_scan(), Ok(None)));
        assert!(controller.complete_scan(new_generation));
        assert!(matches!(
            controller.request_scan(),
            Ok(Some(NetworkIntent::Scan))
        ));
    }

    #[test]
    fn hidden_ssid_accepts_one_to_thirty_two_bytes_only() {
        assert!(hidden_ssid_bytes("").is_err());
        assert_eq!(hidden_ssid_bytes("a").expect("one byte"), b"a".to_vec());
        assert_eq!(
            hidden_ssid_bytes(&"x".repeat(32)).expect("32 bytes").len(),
            32
        );
        assert!(hidden_ssid_bytes(&"x".repeat(33)).is_err());
        // Two-byte UTF-8 characters count by bytes: sixteen of them fill 32 bytes exactly.
        assert!(hidden_ssid_bytes(&"é".repeat(16)).is_ok());
        assert!(hidden_ssid_bytes(&"é".repeat(17)).is_err());
    }

    #[test]
    fn wpa_psk_accepts_a_passphrase_or_a_hex_key_only() {
        assert!(validate_wpa_psk("1234567").is_err());
        assert!(validate_wpa_psk("12345678").is_ok());
        assert!(validate_wpa_psk(&"p".repeat(63)).is_ok());
        assert!(validate_wpa_psk(&"p".repeat(64)).is_err());
        assert!(validate_wpa_psk(&"0123456789abcdef".repeat(4)).is_ok());
        assert!(validate_wpa_psk(&"g".repeat(64)).is_err());
    }

    #[test]
    fn hidden_join_validates_generation_ssid_and_secret() {
        let mut controller = NetworkController::default();
        controller.service_appeared();
        let generation = controller.generation();
        assert_eq!(
            controller.request_join_hidden("Office", None, generation),
            Ok(NetworkIntent::JoinHidden {
                ssid: b"Office".to_vec(),
                secret: None,
            })
        );
        let intent = controller
            .request_join_hidden("Office", Some("correct horse".to_owned()), generation)
            .expect("valid hidden join");
        assert!(!format!("{intent:?}").contains("correct horse"));
        assert!(
            controller
                .request_join_hidden("", None, generation)
                .is_err()
        );
        assert!(
            controller
                .request_join_hidden("Office", Some("short".to_owned()), generation)
                .is_err()
        );
        assert_eq!(
            controller
                .request_join_hidden("Office", None, generation.wrapping_add(1))
                .expect_err("stale generation")
                .code,
            ErrorCode::StaleRevision
        );
        assert_eq!(
            NetworkController::default()
                .request_join_hidden("Office", None, 0)
                .expect_err("offline")
                .code,
            ErrorCode::Unavailable
        );
    }

    #[test]
    fn captive_portal_url_is_http_or_https_without_whitespace() {
        assert_eq!(
            captive_portal_open_url("http://nmcheck.example/check?x=1"),
            Some("http://nmcheck.example/check?x=1".to_owned())
        );
        assert!(captive_portal_open_url("https://login.example/").is_some());
        assert!(captive_portal_open_url("ftp://files.example/").is_none());
        assert!(captive_portal_open_url("http://").is_none());
        assert!(captive_portal_open_url("").is_none());
        assert!(captive_portal_open_url("http://a b.example/").is_none());
        assert!(captive_portal_open_url("http://a.example/\n--flag").is_none());
        let too_long = format!("http://{}", "a".repeat(MAX_CAPTIVE_PORTAL_URL_BYTES));
        assert!(captive_portal_open_url(&too_long).is_none());
    }

    #[test]
    fn snapshot_carries_the_captive_portal_marker() {
        let mut controller = NetworkController::default();
        controller.service_appeared();
        let generation = controller.generation();
        assert_eq!(controller.snapshot().captive_portal, None);
        let _ = controller.inject_status(
            NetworkStatus {
                snapshot: NetworkSnapshot {
                    captive_portal: Some("http://nmcheck.example/".to_owned()),
                    ..NetworkSnapshot::default()
                },
                ..NetworkStatus::default()
            },
            generation,
        );
        assert_eq!(
            controller.snapshot().captive_portal,
            Some("http://nmcheck.example/".to_owned())
        );
    }
}
