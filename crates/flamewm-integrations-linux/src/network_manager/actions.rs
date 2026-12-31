use super::reply::*;
use super::*;

pub(super) enum SecretAgentCall {
    GetSecrets {
        profile: String,
        setting_name: String,
        secret_key: String,
        /// `NetworkManager` allows asking the user (`ALLOW_INTERACTION`, `REQUEST_NEW` or `USER_REQUESTED`).
        may_interact: bool,
        /// `NetworkManager` rejected the secret it held and asks again (`REQUEST_NEW`).
        request_new: bool,
        reply: Option<Message>,
    },
    CancelGetSecrets {
        profile: String,
        setting_name: String,
        reply: Option<Message>,
    },
    /// A reply owed to `NetworkManager` that changes no secret state: an empty return for
    /// SaveSecrets/DeleteSecrets (the agent stores nothing), or `UnknownMethod` for other members.
    SendReply { reply: Option<Message> },
}

pub(super) struct SecretContext {
    pub(super) request_id: u64,
    pub(super) profile: String,
    pub(super) sent_at: Instant,
    pub(super) setting_name: String,
    pub(super) secret_key: String,
    pub(super) reply: Option<Message>,
}

/// Owns a submitted Wi-Fi password until its single consumer takes it. Any early error return
/// drops the guard, which wipes the text instead of leaving it in freed heap memory.
pub(super) struct SecretGuard(String);

impl SecretGuard {
    pub(super) fn new(secret: String) -> Self {
        Self(secret)
    }

    /// Moves the password out for `NetworkManager`; the guard keeps an empty string.
    pub(super) fn take(&mut self) -> String {
        std::mem::take(&mut self.0)
    }

    /// Borrows the password for a single use (the guard keeps it, and still wipes it on drop).
    pub(super) fn as_str(&self) -> &str {
        &self.0
    }
}

impl Drop for SecretGuard {
    fn drop(&mut self) {
        flamewm_api::system::wipe_secret_string(&mut self.0);
    }
}

/// Which password request is open. A new network's password creates its profile on submit;
/// a saved profile's password is accepted only as the answer to `NetworkManager`'s own request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum SecretPrompt {
    NewNetwork { access_point: String },
    SavedNetwork { access_point: String },
}

/// One Wi-Fi activation. Only a profile this attempt created may be deleted on failure.
/// Which profile write a submitted password performs: a new network creates its profile,
/// a known network's saved profile is updated in place before activation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum SecretSubmitPlan {
    CreateProfile { access_point: String },
    UpdateSavedProfile { access_point: String },
}

pub(super) fn secret_submit_plan(prompt: &SecretPrompt) -> SecretSubmitPlan {
    match prompt {
        SecretPrompt::NewNetwork { access_point } => SecretSubmitPlan::CreateProfile {
            access_point: access_point.clone(),
        },
        SecretPrompt::SavedNetwork { access_point } => SecretSubmitPlan::UpdateSavedProfile {
            access_point: access_point.clone(),
        },
    }
}

impl NetworkManagerProvider {
    /// Queue supported `NetworkManager` requests. Native signals remain sole snapshot authority.
    /// Actions can move controller state (pending flags, secret prompts), so the cached snapshot
    /// is refreshed after every request, whether or not it was accepted.
    pub fn perform_action(
        &mut self,
        action: SystemAction,
        snapshot: &NetworkSnapshot,
    ) -> FlameResult<()> {
        let result = self.perform_action_request(action, snapshot);
        self.refresh_snapshot_cache();
        result
    }

    fn perform_action_request(
        &mut self,
        action: SystemAction,
        snapshot: &NetworkSnapshot,
    ) -> FlameResult<()> {
        if snapshot.generation != self.controller.generation() {
            return Err(FlameError::stale("stale NetworkManager service generation"));
        }
        match action {
            SystemAction::SetWifiEnabled(enabled) => {
                if !self.status.snapshot.wifi_hardware_enabled {
                    return Err(FlameError::unavailable(
                        "Wi-Fi is blocked by a hardware switch",
                    ));
                }
                if self.wifi_pending == Some(enabled)
                    || (self.wifi_pending.is_none() && self.status.snapshot.wifi_enabled == enabled)
                {
                    return Ok(());
                }
                let _ = self.controller.request_set_wifi_enabled(enabled)?;
                let mut message = method_call(
                    NETWORK_MANAGER_SERVICE,
                    NETWORK_MANAGER_ROOT,
                    PROPERTIES_INTERFACE,
                    SET,
                )?;
                message.append_items(&[
                    MessageItem::Str(NETWORK_MANAGER_INTERFACE.to_owned()),
                    MessageItem::Str("WirelessEnabled".to_owned()),
                    MessageItem::Variant(Box::new(MessageItem::Bool(enabled))),
                ]);
                let generation = self.controller.generation();
                self.mark_wifi_pending(enabled);
                self.publish_status();
                let queued = self.queue(
                    message,
                    PendingRequest::SetWifiEnabled {
                        target: enabled,
                        generation,
                    },
                );
                if queued.is_err() {
                    self.settle_wifi_pending();
                    self.publish_status();
                }
                queued
            }
            SystemAction::Disconnect => {
                let _ = self.controller.request_disconnect(snapshot.generation)?;
                if snapshot.active_path.is_empty() {
                    return Err(FlameError::unsupported(
                        "no active NetworkManager connection",
                    ));
                }
                let message = root_call(DEACTIVATE_CONNECTION)?.append1(
                    dbus::Path::new(snapshot.active_path.clone())
                        .map_err(|error| FlameError::new(ErrorCode::InvalidArgument, error))?,
                );
                self.queue(message, PendingRequest::Action)
            }
            SystemAction::ConnectKnown { access_point_path } => {
                let device = self.device_for_access_point(&access_point_path)?;
                let is_open_unknown =
                    self.access_points
                        .get(&access_point_path)
                        .is_some_and(|access_point| {
                            !access_point.secured
                                && !snapshot
                                    .access_points
                                    .iter()
                                    .any(|ap| ap.path == access_point_path && ap.known)
                        });
                if is_open_unknown {
                    let _ = self
                        .controller
                        .request_connect_open(&access_point_path, snapshot.generation)?;
                    let ssid = self.ssid_bytes_for_access_point(&access_point_path)?;
                    self.queue_add_and_activate_open(ssid, device, access_point_path)
                } else {
                    let _ = self
                        .controller
                        .request_connect_known(&access_point_path, snapshot.generation)?;
                    self.connect_saved(access_point_path)
                }
            }
            SystemAction::ConnectWifi {
                access_point_path,
                generation,
            } => match self
                .controller
                .request_connect_wifi(&access_point_path, generation)?
            {
                NetworkIntent::ConnectKnown { .. } => self.connect_saved(access_point_path),
                NetworkIntent::RequestSecret { .. } => self.prompt_new_network(access_point_path),
                _ => Err(FlameError::unsupported(
                    "unexpected NetworkManager Wi-Fi intent",
                )),
            },
            SystemAction::JoinHiddenWifi {
                ssid,
                secret,
                generation,
            } => {
                if !self.status.snapshot.wifi_hardware_enabled {
                    return Err(FlameError::unavailable(
                        "Wi-Fi is blocked by a hardware switch",
                    ));
                }
                if !self.status.snapshot.wifi_enabled {
                    return Err(FlameError::unavailable("Wi-Fi is disabled"));
                }
                let NetworkIntent::JoinHidden { ssid, secret } = self
                    .controller
                    .request_join_hidden(&ssid, secret, generation)?
                else {
                    return Err(FlameError::unsupported(
                        "unexpected NetworkManager hidden-network intent",
                    ));
                };
                let device = self.hidden_join_device()?;
                self.queue_add_and_activate_hidden(ssid, secret, device)
            }
            SystemAction::SubmitNetworkSecret {
                request_id,
                generation,
                secret,
            } => self.submit_network_secret(request_id, generation, secret),
            SystemAction::CancelNetworkSecret {
                request_id,
                generation,
            } => {
                let _ = self
                    .controller
                    .request_cancel_secret(request_id, generation)?;
                self.secret_prompt = None;
                self.attempts.clear();
                if let Some(context) = self.secret_context.take() {
                    self.send_user_canceled(context.reply)?;
                }
                Ok(())
            }
            SystemAction::VpnConnection(action) => match action.op {
                flamewm_api::system::VpnConnectionOp::Activate => {
                    let message = vpn::get_connection_by_uuid_message(action.uuid.as_str())?;
                    self.queue(message, PendingRequest::VpnLookup)
                }
                flamewm_api::system::VpnConnectionOp::Deactivate => {
                    let message = vpn::active_connections_message()?;
                    let uuid = action.uuid.as_str().to_owned();
                    self.queue(message, PendingRequest::VpnActiveList { uuid })
                }
            },
            SystemAction::ForgetWifiProfile {
                profile_path,
                generation,
            } => {
                self.check_wifi_profile_action(generation, &profile_path)?;
                let active = self.wifi_active_for_forget(&profile_path)?;
                self.queue(
                    profile_call(&profile_path, DELETE)?,
                    PendingRequest::ForgetProfile {
                        generation,
                        profile: profile_path,
                        active,
                    },
                )
            }
            SystemAction::SetWifiProfileAutoconnect {
                profile_path,
                autoconnect,
                generation,
            } => {
                self.check_wifi_profile_action(generation, &profile_path)?;
                self.queue(
                    profile_call(&profile_path, GET_SETTINGS)?,
                    PendingRequest::ReadAutoconnect {
                        generation,
                        profile: profile_path,
                        enabled: autoconnect,
                    },
                )?;
                Ok(())
            }
            SystemAction::Scan => {
                if !self.status.snapshot.wifi_hardware_enabled {
                    return Err(FlameError::unavailable(
                        "Wi-Fi is blocked by a hardware switch",
                    ));
                }
                if !self.status.snapshot.wifi_enabled {
                    return Err(FlameError::unavailable("Wi-Fi is disabled"));
                }
                let Some(_) = self.controller.request_scan()? else {
                    return Ok(());
                };
                // Scans are only legal once a device can scan: NMDeviceState DISCONNECTED (30)
                // or later. Unavailable (20) and unmanaged devices are skipped, not failed.
                // An adapter asked recently is skipped too: the daemon rate-limits scans and
                // the cached results are still fresh.
                let now = Instant::now();
                let scan_capable = self
                    .wifi_devices
                    .values()
                    .any(|wifi| wifi.state >= DEVICE_STATE_DISCONNECTED);
                let devices = self
                    .wifi_devices
                    .iter()
                    .filter(|(path, wifi)| {
                        wifi.state >= DEVICE_STATE_DISCONNECTED
                            && self.scan_requested.get(*path).is_none_or(|at| {
                                now.saturating_duration_since(*at) >= MIN_SCAN_INTERVAL
                            })
                    })
                    .map(|(path, _)| path.clone())
                    .collect::<Vec<_>>();
                if devices.is_empty() {
                    let _ = self.controller.complete_scan(self.controller.generation());
                    return if scan_capable {
                        Ok(())
                    } else {
                        Err(FlameError::unsupported(
                            "NetworkManager has no scan-capable wireless device",
                        ))
                    };
                }
                let controller = &mut self.controller;
                let pump = &mut self.pump;
                let pending = &mut self.pending;
                let pending_sent_at = &mut self.pending_sent_at;
                let generation = controller.generation();
                queue_scan_requests(controller, &devices, |device| {
                    let message = method_call(
                        NETWORK_MANAGER_SERVICE,
                        device,
                        "org.freedesktop.NetworkManager.Device.Wireless",
                        REQUEST_SCAN,
                    )?
                    .append1(empty_dict());
                    let serial = pump.send(message)?;
                    pending.insert(serial, PendingRequest::Scan { generation });
                    pending_sent_at.insert(serial, now);
                    Ok(())
                })?;
                for device in &devices {
                    self.scan_requested.insert(device.clone(), now);
                }
                Ok(())
            }
            _ => Err(FlameError::unsupported(
                "system action is not a NetworkManager action",
            )),
        }
    }
}

impl NetworkManagerProvider {
    fn check_wifi_profile_action(&self, generation: u64, path: &str) -> FlameResult<()> {
        if generation != self.controller.generation() {
            return Err(FlameError::stale("stale NetworkManager service generation"));
        }
        if !self.wifi_profile_metadata.contains_key(path) {
            return Err(FlameError::new(
                ErrorCode::NotFound,
                "saved Wi-Fi profile was not found",
            ));
        }
        Ok(())
    }
    pub(super) fn add_match(&mut self, rule: &str) -> FlameResult<()> {
        let message = method_call(DBUS_SERVICE, DBUS_ROOT, DBUS_INTERFACE, ADD_MATCH)?
            .append1(rule.to_owned());
        self.queue(message, PendingRequest::AddMatch)
    }

    pub(super) fn queue_service_owner_request(&mut self) -> FlameResult<()> {
        let message = method_call(DBUS_SERVICE, DBUS_ROOT, DBUS_INTERFACE, "GetNameOwner")?
            .append1(NETWORK_MANAGER_SERVICE.to_owned());
        self.queue(message, PendingRequest::ServiceOwner)
    }

    pub(super) fn queue_register_secret_agent(&mut self) -> FlameResult<()> {
        // One registration per daemon generation: the `ServiceOwner` reply
        // and a `NameOwnerChanged` appearance signal race, and neither path
        // may re-register an agent this generation already queued or
        // completed. The flag is set only after the call is queued, so a
        // send failure leaves registration retryable.
        if self.secret_agent_registration == Some(self.generation()) {
            return Ok(());
        }
        let message = secret_agent_registration_message()?;
        self.queue(
            message,
            PendingRequest::RegisterSecretAgent {
                generation: self.generation(),
            },
        )?;
        self.secret_agent_registration = Some(self.generation());
        Ok(())
    }

    pub(super) fn queue_devices(&mut self, generation: u64) -> FlameResult<()> {
        let message = root_call(GET_DEVICES)?;
        self.queue(message, PendingRequest::Devices { generation })
    }

    pub(super) fn queue_device_properties(
        &mut self,
        generation: u64,
        device: String,
    ) -> FlameResult<()> {
        let message = get_all_message(
            NETWORK_MANAGER_SERVICE,
            &device,
            "org.freedesktop.NetworkManager.Device",
        )?;
        self.queue(
            message,
            PendingRequest::DeviceProperties { generation, device },
        )
    }

    /// `ActiveAccessPoint` lives on `Device.Wireless`, not on `Device`, so it needs its own read.
    pub(super) fn queue_wireless_properties(
        &mut self,
        generation: u64,
        device: String,
    ) -> FlameResult<()> {
        let message = get_all_message(
            NETWORK_MANAGER_SERVICE,
            &device,
            "org.freedesktop.NetworkManager.Device.Wireless",
        )?;
        self.queue(
            message,
            PendingRequest::WirelessProperties { generation, device },
        )
    }

    pub(super) fn queue_access_points(
        &mut self,
        generation: u64,
        device: String,
    ) -> FlameResult<()> {
        let message = method_call(
            NETWORK_MANAGER_SERVICE,
            &device,
            "org.freedesktop.NetworkManager.Device.Wireless",
            GET_ACCESS_POINTS,
        )?;
        self.queue(message, PendingRequest::AccessPoints { generation, device })
    }

    pub(super) fn queue_access_point_properties(
        &mut self,
        generation: u64,
        access_point: String,
        device: String,
    ) -> FlameResult<()> {
        let message = get_all_message(
            NETWORK_MANAGER_SERVICE,
            &access_point,
            "org.freedesktop.NetworkManager.AccessPoint",
        )?;
        self.queue(
            message,
            PendingRequest::AccessPointProperties {
                generation,
                access_point,
                device,
            },
        )
    }

    pub(super) fn queue_profiles(&mut self, generation: u64) -> FlameResult<()> {
        self.next_profile_refresh = self.next_profile_refresh.saturating_add(1);
        let refresh_id = self.next_profile_refresh;
        let message = method_call(
            NETWORK_MANAGER_SERVICE,
            "/org/freedesktop/NetworkManager/Settings",
            "org.freedesktop.NetworkManager.Settings",
            LIST_CONNECTIONS,
        )?;
        self.queue(
            message,
            PendingRequest::Profiles {
                generation,
                refresh_id,
            },
        )
    }

    pub(super) fn queue_profile_settings(
        &mut self,
        generation: u64,
        refresh_id: u64,
        profile: String,
    ) -> FlameResult<()> {
        let message = profile_call(&profile, "GetSettings")?;
        self.queue(
            message,
            PendingRequest::ProfileSettings {
                generation,
                refresh_id,
                profile,
            },
        )
    }

    pub(super) fn queue_activate_connection(
        &mut self,
        attempt: u64,
        profile: String,
        device: String,
        access_point: String,
    ) -> FlameResult<()> {
        // Record the selected profile before NetworkManager can request its
        // secret. The active-device properties may still describe the prior
        // connection when GetSecrets arrives.
        if let Some(current) = self
            .attempts
            .current
            .as_mut()
            .filter(|a| a.id == attempt && !a.created)
        {
            current.profile = Some(profile.clone());
        }
        let message = root_call(ACTIVATE_CONNECTION)?.append3(
            object_path(profile)?,
            object_path(device)?,
            object_path(access_point)?,
        );
        self.queue(message, PendingRequest::ActivateConnection { attempt })
    }

    pub(super) fn queue_saved_settings(
        &mut self,
        attempt: u64,
        profile: String,
        device: String,
        access_point: String,
        secret: SecretGuard,
    ) -> FlameResult<()> {
        let message = profile_call(&profile, GET_SETTINGS)?;
        self.queue(
            message,
            PendingRequest::SavedSettings {
                attempt,
                profile,
                device,
                access_point,
                secret,
            },
        )
    }

    pub(super) fn queue_update_saved_profile(
        &mut self,
        attempt: u64,
        profile: String,
        device: String,
        access_point: String,
        settings: MessageItem,
    ) -> FlameResult<()> {
        let message = update_connection_message(&profile, settings)?;
        self.queue(
            message,
            PendingRequest::UpdateSavedProfile {
                attempt,
                profile,
                device,
                access_point,
            },
        )
    }

    pub(super) fn queue_delete_profile(&mut self, profile: String) -> FlameResult<()> {
        let message = profile_call(&profile, DELETE)?;
        self.queue(message, PendingRequest::Action)
    }

    pub(super) fn queue_add_and_activate_open(
        &mut self,
        ssid: Vec<u8>,
        device: String,
        access_point: String,
    ) -> FlameResult<()> {
        let label = String::from_utf8_lossy(&ssid).into_owned();
        let wireless = string_dict(
            "open wireless",
            vec![("ssid".to_owned(), MessageItem::from(ssid.as_slice()))],
        )?;
        let connection = string_dict("open connection", connection_entries(label))?;
        let settings = MessageItem::new_dict(vec![
            (MessageItem::Str("connection".to_owned()), connection),
            (MessageItem::Str("802-11-wireless".to_owned()), wireless),
        ])
        .map_err(|_| FlameError::invalid("NetworkManager open settings are invalid"))?;
        let message = add_and_activate_message(settings, device, access_point)?;
        self.queue(message, PendingRequest::Action)
    }

    pub(super) fn queue_add_and_activate_secure(
        &mut self,
        attempt: u64,
        ssid: Vec<u8>,
        device: String,
        access_point: String,
        secret: String,
    ) -> FlameResult<()> {
        let wireless = string_dict(
            "secure wireless",
            vec![("ssid".to_owned(), MessageItem::from(ssid.as_slice()))],
        )?;
        // psk-flags NONE (0) stores the password in the profile, so it survives a successful connect.
        let security = string_dict(
            "secure wireless security",
            vec![
                (
                    "key-mgmt".to_owned(),
                    MessageItem::Str("wpa-psk".to_owned()),
                ),
                ("psk".to_owned(), MessageItem::Str(secret)),
                ("psk-flags".to_owned(), MessageItem::UInt32(0)),
            ],
        )?;
        let connection = string_dict(
            "secure connection",
            connection_entries(String::from_utf8_lossy(&ssid).into_owned()),
        )?;
        let settings = MessageItem::new_dict(vec![
            (MessageItem::Str("connection".to_owned()), connection),
            (MessageItem::Str("802-11-wireless".to_owned()), wireless),
            (
                MessageItem::Str("802-11-wireless-security".to_owned()),
                security,
            ),
        ])
        .map_err(|_| FlameError::invalid("NetworkManager secure settings are invalid"))?;
        let message = add_and_activate_message(settings, device, access_point)?;
        self.queue(message, PendingRequest::AddAndActivateSecure { attempt })
    }

    /// Joins a hidden network through `AddAndActivateConnection` with the root path as the access
    /// point: `NetworkManager` probes for the SSID, so no scanned access point is needed.
    pub(super) fn queue_add_and_activate_hidden(
        &mut self,
        ssid: Vec<u8>,
        secret: Option<String>,
        device: String,
    ) -> FlameResult<()> {
        let settings = hidden_wifi_settings(&ssid, secret)?;
        let message = add_and_activate_message(settings, device, NO_ACCESS_POINT.to_owned())?;
        self.queue(message, PendingRequest::Action)
    }

    /// The Wi-Fi device that joins a hidden network: the scan interface when it is usable, else the
    /// first usable device in path order.
    pub(super) fn hidden_join_device(&self) -> FlameResult<String> {
        let scan_interface = self.status.snapshot.interface.as_str();
        let preferred = self.wifi_devices.iter().find(|(_, wifi)| {
            wifi_can_join(wifi) && !scan_interface.is_empty() && wifi.interface == scan_interface
        });
        preferred
            .or_else(|| {
                self.wifi_devices
                    .iter()
                    .find(|(_, wifi)| wifi_can_join(wifi))
            })
            .map(|(path, _)| path.clone())
            .ok_or_else(|| FlameError::unavailable("no Wi-Fi device can join a network"))
    }

    /// Raw SSID bytes of a scanned access point. Never used for display; the connection label
    /// renders them lossily.
    pub(super) fn ssid_bytes_for_access_point(&self, access_point: &str) -> FlameResult<Vec<u8>> {
        self.access_points
            .get(access_point)
            .map(|access_point| access_point.ssid_bytes.clone())
            .ok_or_else(|| {
                FlameError::new(
                    ErrorCode::NotFound,
                    "NetworkManager access point was not found",
                )
            })
    }

    pub(super) fn secret_or_attempt_pending(&self) -> bool {
        self.secret_prompt.is_some() || self.secret_context.is_some() || self.attempts.is_busy()
    }

    pub(super) fn busy_error() -> FlameError {
        FlameError::new(
            ErrorCode::Busy,
            "NetworkManager connection attempt is already pending",
        )
    }

    /// Activate a saved profile. Its failure may only re-prompt; the profile is never deleted.
    pub(super) fn connect_saved(&mut self, access_point: String) -> FlameResult<()> {
        if self.secret_or_attempt_pending() {
            return Err(Self::busy_error());
        }
        let device = self.device_for_access_point(&access_point)?;
        let profile = self.profile_for_access_point(&access_point)?;
        self.queue_attempt(
            access_point.clone(),
            device.clone(),
            false,
            |this, attempt| this.queue_activate_connection(attempt, profile, device, access_point),
        )
    }

    /// Begin an attempt and queue its request; a failed queue clears the attempt.
    fn queue_attempt(
        &mut self,
        access_point: String,
        device: String,
        secured: bool,
        queue: impl FnOnce(&mut Self, u64) -> FlameResult<()>,
    ) -> FlameResult<()> {
        let attempt = self.attempts.begin(access_point, device, secured);
        let result = queue(self, attempt);
        self.clear_attempt_on_error(result)
    }

    /// A request that failed to queue must not leave its attempt pending.
    pub(super) fn clear_attempt_on_error<T>(&mut self, result: FlameResult<T>) -> FlameResult<T> {
        if result.is_err() {
            self.attempts.clear();
        }
        result
    }

    /// Open the password prompt for an unknown secured network. Nothing reaches `NetworkManager`
    /// until the user submits, so a cancelled prompt leaves no profile behind.
    pub(super) fn prompt_new_network(&mut self, access_point: String) -> FlameResult<()> {
        if self.secret_or_attempt_pending() {
            return Err(Self::busy_error());
        }
        self.device_for_access_point(&access_point)?;
        self.ssid_bytes_for_access_point(&access_point)?;
        self.reopen_prompt(SecretPrompt::NewNetwork { access_point })
    }

    pub(super) fn reopen_prompt(&mut self, prompt: SecretPrompt) -> FlameResult<()> {
        self.reopen_prompt_with_retry(prompt, false)
    }

    fn reopen_prompt_with_retry(
        &mut self,
        prompt: SecretPrompt,
        authentication_retry: bool,
    ) -> FlameResult<()> {
        self.cancel_secret_context()?;
        let access_point = match &prompt {
            SecretPrompt::NewNetwork { access_point }
            | SecretPrompt::SavedNetwork { access_point } => access_point.clone(),
        };
        let _ = self
            .controller
            .request_secret_from_agent_with_retry(access_point, authentication_retry)?;
        self.secret_prompt = Some(prompt);
        Ok(())
    }

    pub(super) fn submit_network_secret(
        &mut self,
        request_id: u64,
        generation: u64,
        secret: String,
    ) -> FlameResult<()> {
        let mut secret = SecretGuard::new(secret);
        // Checked before anything is consumed: the guard wipes the rejected text on return.
        if secret.0.len() > MAX_WIFI_SECRET_BYTES {
            return Err(FlameError::invalid("Wi-Fi secret is longer than allowed"));
        }
        if self
            .secret_context
            .as_ref()
            .is_some_and(|context| context.request_id == request_id)
        {
            // NetworkManager is waiting on its SecretAgent request; its reply carries the password.
            let NetworkIntent::SubmitSecret { secret, .. } = self
                .controller
                .request_submit_secret(request_id, generation, secret.take())?
            else {
                return Err(FlameError::unsupported(
                    "unexpected NetworkManager secret intent",
                ));
            };
            let mut secret = SecretGuard::new(secret);
            self.secret_prompt = None;
            let Some(context) = self.secret_context.take() else {
                return Err(FlameError::new(
                    ErrorCode::NotFound,
                    "NetworkManager secret request was not found",
                ));
            };
            if let Some(reply) = context.reply {
                self.pump.send(secret_reply(
                    reply,
                    context.setting_name,
                    context.secret_key,
                    secret.take(),
                )?)?;
            }
            return Ok(());
        }
        let Some(prompt) = self.secret_prompt.clone() else {
            return Err(FlameError::new(
                ErrorCode::NotFound,
                "NetworkManager secret request was not found",
            ));
        };
        match secret_submit_plan(&prompt) {
            SecretSubmitPlan::CreateProfile { access_point } => {
                self.create_secured_profile(request_id, generation, access_point, secret.take())
            }
            SecretSubmitPlan::UpdateSavedProfile { access_point } => {
                self.update_saved_profile(request_id, generation, access_point, secret.take())
            }
        }
    }

    /// Validate lookups first so a failed lookup leaves the prompt intact. The saved profile
    /// is read, its psk replaced, then activated; the profile itself is never deleted.
    pub(super) fn update_saved_profile(
        &mut self,
        request_id: u64,
        generation: u64,
        access_point: String,
        secret: String,
    ) -> FlameResult<()> {
        let mut secret = SecretGuard::new(secret);
        let device = self.device_for_access_point(&access_point)?;
        let profile = self.profile_for_access_point(&access_point)?;
        let NetworkIntent::SubmitSecret { secret, .. } =
            self.controller
                .request_submit_secret(request_id, generation, secret.take())?
        else {
            return Err(FlameError::unsupported(
                "unexpected NetworkManager secret intent",
            ));
        };
        self.secret_prompt = None;
        self.queue_attempt(
            access_point.clone(),
            device.clone(),
            false,
            |this, attempt| {
                this.queue_saved_settings(
                    attempt,
                    profile,
                    device,
                    access_point,
                    SecretGuard::new(secret),
                )
            },
        )
    }

    /// Validate the request and lookups first so a failed lookup leaves the prompt intact.
    pub(super) fn create_secured_profile(
        &mut self,
        request_id: u64,
        generation: u64,
        access_point: String,
        secret: String,
    ) -> FlameResult<()> {
        let mut secret = SecretGuard::new(secret);
        let device = self.device_for_access_point(&access_point)?;
        let ssid = self.ssid_bytes_for_access_point(&access_point)?;
        let NetworkIntent::SubmitSecret { secret, .. } =
            self.controller
                .request_submit_secret(request_id, generation, secret.take())?
        else {
            return Err(FlameError::unsupported(
                "unexpected NetworkManager secret intent",
            ));
        };
        self.secret_prompt = None;
        self.queue_attempt(
            access_point.clone(),
            device.clone(),
            true,
            |this, attempt| {
                this.queue_add_and_activate_secure(attempt, ssid, device, access_point, secret)
            },
        )
    }

    pub(super) fn apply_attempt_effect(&mut self, effect: AttemptEffect) -> FlameResult<()> {
        match effect {
            AttemptEffect::None => Ok(()),
            AttemptEffect::RetryNewNetwork {
                access_point,
                profile,
                authentication_retry,
            } => {
                if let Some(profile) = profile {
                    self.wireless_profiles.remove(&profile);
                    self.queue_delete_profile(profile)?;
                    self.publish_access_points();
                }
                self.reopen_prompt_with_retry(
                    SecretPrompt::NewNetwork { access_point },
                    authentication_retry,
                )
            }
            AttemptEffect::RetrySavedNetwork {
                access_point,
                authentication_retry,
            } => self.reopen_prompt_with_retry(
                SecretPrompt::SavedNetwork { access_point },
                authentication_retry,
            ),
        }
    }

    /// The saved-profile AP a `NetworkManager` `GetSecrets` request may be answered for.
    pub(super) fn saved_secret_access_point(&self) -> Option<String> {
        match &self.secret_prompt {
            Some(SecretPrompt::SavedNetwork { access_point }) => Some(access_point.clone()),
            Some(SecretPrompt::NewNetwork { .. }) => None,
            None => self.attempts.saved_access_point().map(str::to_owned),
        }
    }

    pub(super) fn clear_saved_prompt(&mut self) {
        if matches!(self.secret_prompt, Some(SecretPrompt::SavedNetwork { .. })) {
            self.secret_prompt = None;
            self.controller.cancel_secret_from_agent();
        }
    }

    pub(super) fn device_for_access_point(&self, access_point: &str) -> FlameResult<String> {
        let properties = self.access_points.get(access_point).ok_or_else(|| {
            FlameError::new(
                ErrorCode::NotFound,
                "NetworkManager access point was not found",
            )
        })?;
        if self.wifi_devices.contains_key(&properties.device) {
            Ok(properties.device.clone())
        } else {
            // The adapter disappeared after the scan: the stale AP path must not target it.
            Err(FlameError::new(
                ErrorCode::NotFound,
                "NetworkManager wireless device for access point was not found",
            ))
        }
    }

    pub(super) fn profile_for_access_point(&self, access_point: &str) -> FlameResult<String> {
        let properties = self.access_points.get(access_point).ok_or_else(|| {
            FlameError::new(
                ErrorCode::NotFound,
                "NetworkManager access point was not found",
            )
        })?;
        self.profile_for_row(access_point, properties)
            .map(str::to_owned)
            .ok_or_else(|| {
                if self.profile_for(&properties.ssid_bytes, properties.security).is_some() {
                    FlameError::unavailable(
                        "saved Wi-Fi profile is ambiguous or its active identity is still being identified",
                    )
                } else {
                    FlameError::new(
                        ErrorCode::NotFound,
                        "saved NetworkManager connection profile was not found",
                    )
                }
            })
    }
}

impl NetworkManagerProvider {
    pub(super) fn queue(&mut self, message: Message, request: PendingRequest) -> FlameResult<()> {
        let serial = self.pump.send(message)?;
        self.pending.insert(serial, request);
        self.pending_sent_at.insert(serial, Instant::now());
        Ok(())
    }

    /// Resolve a device's active object asynchronously. Only one probe per
    /// device is in flight, and a changed device invalidates its probe.
    pub(super) fn queue_wifi_active_profile(
        &mut self,
        generation: u64,
        device: &str,
    ) -> FlameResult<()> {
        let Some(wifi) = self.wifi_devices.get(device) else {
            return Ok(());
        };
        if generation != self.controller.generation()
            || wifi.active_connection.is_empty()
            || wifi.active_connection == "/"
            || wifi.active_profile.is_some()
            || wifi.active_profile_probe.is_some()
        {
            return Ok(());
        }
        let active = wifi.active_connection.clone();
        let message = vpn::active_profile_message(&active)?;
        let probe = self.next_active_profile_probe.saturating_add(1).max(1);
        self.next_active_profile_probe = probe;
        self.queue(
            message,
            PendingRequest::WifiActiveProfile {
                generation,
                device: device.to_owned(),
                active,
                probe,
            },
        )?;
        if let Some(wifi) = self.wifi_devices.get_mut(device) {
            wifi.active_profile_probe = Some(probe);
        }
        Ok(())
    }

    /// Fills the VPN row active flags from a root `ActiveConnections` list: one `Uuid` read per
    /// path, then a publish. The list itself rides the reconcile `GetAll`, never its own request.
    pub(super) fn queue_vpn_row_probes(
        &mut self,
        generation: u64,
        paths: Vec<String>,
    ) -> FlameResult<()> {
        self.vpn_active.clear();
        let mut queued = Ok(());
        for path in paths {
            queued = vpn::active_uuid_message(&path).and_then(|message| {
                self.queue(message, PendingRequest::VpnRowsActiveUuid { generation })
            });
            if queued.is_err() {
                break;
            }
        }
        // Publish even when a probe failed to queue, so the rows never lag the cleared set.
        self.publish_vpn();
        queued
    }

    /// Probes the next candidate active connection for a VPN deactivation. Fails when none is left,
    /// so an unknown UUID is an error, not a silent no-op.
    pub(super) fn probe_vpn_active(
        &mut self,
        uuid: String,
        mut candidates: Vec<String>,
    ) -> FlameResult<()> {
        if candidates.is_empty() {
            return Err(FlameError::unsupported(
                "no active NetworkManager VPN connection with that uuid",
            ));
        }
        let path = candidates.remove(0);
        let message = vpn::active_uuid_message(&path)?;
        self.queue(
            message,
            PendingRequest::VpnActiveUuid {
                uuid,
                path,
                remaining: candidates,
            },
        )
    }
}

/// Full settings for `Connection.Update`: the `GetSettings` sections are kept, and only the
/// wireless-security `psk` is replaced with psk-flags NONE (0) so the password is stored.
pub(super) fn saved_profile_update_settings(
    settings: MessageItem,
    secret: &str,
) -> FlameResult<MessageItem> {
    let MessageItem::Dict(sections) = settings else {
        return Err(FlameError::invalid(
            "NetworkManager profile settings are not a dictionary",
        ));
    };
    let mut secured = false;
    let mut updated = Vec::new();
    for (section, value) in sections.into_vec() {
        let value = if item_string(&section, "NetworkManager profile section")?
            == "802-11-wireless-security"
        {
            secured = true;
            wireless_security_with_secret(unwrap_variant(value), secret)?
        } else {
            unwrap_variant(value)
        };
        updated.push((section, value));
    }
    if !secured {
        return Err(FlameError::invalid(
            "NetworkManager saved profile has no wireless security",
        ));
    }
    MessageItem::new_dict(updated)
        .map_err(|_| FlameError::invalid("NetworkManager saved profile settings are invalid"))
}

pub(super) fn profile_autoconnect_settings(
    settings: MessageItem,
    enabled: bool,
) -> FlameResult<MessageItem> {
    let MessageItem::Dict(sections) = settings else {
        return Err(FlameError::invalid(
            "NetworkManager profile settings are not a dictionary",
        ));
    };
    let mut found = false;
    let mut updated = Vec::new();
    for (section, value) in sections.into_vec() {
        if item_string(&section, "NetworkManager profile section")? == "connection" {
            let MessageItem::Dict(properties) = unwrap_variant(value) else {
                return Err(FlameError::invalid(
                    "NetworkManager connection settings are invalid",
                ));
            };
            let mut entries = Vec::new();
            for (key, value) in properties.into_vec() {
                if item_string(&key, "NetworkManager connection property")? == "autoconnect" {
                    found = true;
                    entries.push((
                        key,
                        MessageItem::Variant(Box::new(MessageItem::Bool(enabled))),
                    ));
                } else {
                    entries.push((key, MessageItem::Variant(Box::new(unwrap_variant(value)))));
                }
            }
            if !found {
                entries.push((
                    MessageItem::Str("autoconnect".to_owned()),
                    MessageItem::Variant(Box::new(MessageItem::Bool(enabled))),
                ));
                found = true;
            }
            updated.push((
                section,
                MessageItem::new_dict(entries).map_err(|_| {
                    FlameError::invalid("NetworkManager connection settings are invalid")
                })?,
            ));
        } else {
            updated.push((
                section,
                MessageItem::Variant(Box::new(unwrap_variant(value))),
            ));
        }
    }
    if !found {
        return Err(FlameError::invalid(
            "NetworkManager profile has no connection settings",
        ));
    }
    MessageItem::new_dict(updated)
        .map_err(|_| FlameError::invalid("NetworkManager profile settings are invalid"))
}

pub(super) fn wireless_security_with_secret(
    security: MessageItem,
    secret: &str,
) -> FlameResult<MessageItem> {
    let MessageItem::Dict(properties) = security else {
        return Err(FlameError::invalid(
            "NetworkManager wireless security section is not a dictionary",
        ));
    };
    let mut entries = Vec::new();
    for (key, value) in properties.into_vec() {
        let name = item_string(&key, "NetworkManager wireless security property")?;
        if name == "psk" || name == "psk-flags" {
            continue;
        }
        entries.push((key, MessageItem::Variant(Box::new(unwrap_variant(value)))));
    }
    entries.push((
        MessageItem::Str("psk".to_owned()),
        MessageItem::Variant(Box::new(MessageItem::Str(secret.to_owned()))),
    ));
    entries.push((
        MessageItem::Str("psk-flags".to_owned()),
        MessageItem::Variant(Box::new(MessageItem::UInt32(0))),
    ));
    MessageItem::new_dict(entries)
        .map_err(|_| FlameError::invalid("NetworkManager wireless security settings are invalid"))
}

/// `Settings.Connection.Update(a{sa{sv}})` on one saved profile.
pub(super) fn update_connection_message(
    profile: &str,
    settings: MessageItem,
) -> FlameResult<Message> {
    Ok(profile_call(profile, UPDATE)?.append1(settings))
}

fn root_call(member: &str) -> FlameResult<Message> {
    method_call(
        NETWORK_MANAGER_SERVICE,
        NETWORK_MANAGER_ROOT,
        NETWORK_MANAGER_INTERFACE,
        member,
    )
}

fn profile_call(profile: &str, member: &str) -> FlameResult<Message> {
    method_call(
        NETWORK_MANAGER_SERVICE,
        profile,
        SETTINGS_CONNECTION_INTERFACE,
        member,
    )
}

/// Build a string-keyed settings dictionary; `what` names it in the invalid-settings error.
fn string_dict(what: &str, entries: Vec<(String, MessageItem)>) -> FlameResult<MessageItem> {
    MessageItem::from_dict(entries.into_iter().map(Ok::<_, FlameError>))
        .map_err(|_| FlameError::invalid(format!("NetworkManager {what} settings are invalid")))
}

/// The `connection` section shared by open and secured `AddAndActivateConnection`.
fn connection_entries(ssid: String) -> Vec<(String, MessageItem)> {
    vec![
        ("id".to_owned(), MessageItem::Str(ssid)),
        (
            "type".to_owned(),
            MessageItem::Str("802-11-wireless".to_owned()),
        ),
    ]
}

/// Access-point object path that means "no specific access point" in `AddAndActivateConnection`.
const NO_ACCESS_POINT: &str = "/";

/// A Wi-Fi device past `DISCONNECTED` can activate a connection.
fn wifi_can_join(wifi: &WifiDevice) -> bool {
    wifi.state >= DEVICE_STATE_DISCONNECTED
}

/// Settings for a network that does not broadcast its SSID. `hidden = true` tells `NetworkManager` to
/// probe for it. A secret adds the WPA-PSK security section, as the secured join does.
pub(super) fn hidden_wifi_settings(
    ssid: &[u8],
    secret: Option<String>,
) -> FlameResult<MessageItem> {
    let wireless = string_dict(
        "hidden wireless",
        vec![
            ("ssid".to_owned(), MessageItem::from(ssid)),
            ("hidden".to_owned(), MessageItem::Bool(true)),
        ],
    )?;
    let connection = string_dict(
        "hidden connection",
        connection_entries(String::from_utf8_lossy(ssid).into_owned()),
    )?;
    let mut sections = vec![
        (MessageItem::Str("connection".to_owned()), connection),
        (MessageItem::Str("802-11-wireless".to_owned()), wireless),
    ];
    if let Some(secret) = secret {
        // psk-flags NONE (0) stores the passphrase in the profile, as the secured join does.
        let security = string_dict(
            "hidden wireless security",
            vec![
                (
                    "key-mgmt".to_owned(),
                    MessageItem::Str("wpa-psk".to_owned()),
                ),
                ("psk".to_owned(), MessageItem::Str(secret)),
                ("psk-flags".to_owned(), MessageItem::UInt32(0)),
            ],
        )?;
        sections.push((
            MessageItem::Str("802-11-wireless-security".to_owned()),
            security,
        ));
    }
    MessageItem::new_dict(sections)
        .map_err(|_| FlameError::invalid("NetworkManager hidden settings are invalid"))
}

fn add_and_activate_message(
    settings: MessageItem,
    device: String,
    access_point: String,
) -> FlameResult<Message> {
    Ok(root_call(ADD_AND_ACTIVATE_CONNECTION)?.append3(
        settings,
        object_path(device)?,
        object_path(access_point)?,
    ))
}

pub(super) fn secret_reply(
    reply: Message,
    setting_name: String,
    secret_key: String,
    secret: String,
) -> FlameResult<Message> {
    let setting = MessageItem::from_dict(
        vec![(
            secret_key,
            MessageItem::Variant(Box::new(MessageItem::Str(secret))),
        )]
        .into_iter()
        .map(Ok::<_, FlameError>),
    )
    .map_err(|_| FlameError::invalid("NetworkManager SecretAgent secret reply is invalid"))?;
    let secrets = MessageItem::new_dict(vec![(MessageItem::Str(setting_name), setting)])
        .map_err(|_| FlameError::invalid("NetworkManager SecretAgent secret reply is invalid"))?;
    Ok(reply.append1(secrets))
}

pub(super) fn user_canceled_reply(reply: Message) -> FlameResult<Message> {
    secret_error_reply(
        reply,
        USER_CANCELED,
        "NetworkManager secret request canceled",
    )
}

/// Answers a background request that `NetworkManager` may not prompt for.
pub(super) fn no_secrets_reply(reply: Message) -> FlameResult<Message> {
    secret_error_reply(
        reply,
        NO_SECRETS,
        "NetworkManager secret request needs user interaction",
    )
}

fn secret_error_reply(reply: Message, name: &str, text: &str) -> FlameResult<Message> {
    let name =
        ErrorName::new(name).map_err(|error| FlameError::new(ErrorCode::InvalidArgument, error))?;
    let message = CString::new(text).map_err(|_| {
        FlameError::new(
            ErrorCode::InternalFailure,
            "SecretAgent error message is invalid",
        )
    })?;
    Ok(reply.error(&name, &message))
}

/// Queue one `RequestScan` per device. A failed queue clears the controller's pending scan so a
/// later Scan is not blocked; replies already in flight complete harmlessly.
pub(super) fn queue_scan_requests<F>(
    controller: &mut NetworkController,
    devices: &[String],
    mut queue_one: F,
) -> FlameResult<()>
where
    F: FnMut(&str) -> FlameResult<()>,
{
    for device in devices {
        if let Err(error) = queue_one(device) {
            let generation = controller.generation();
            let _ = controller.complete_scan(generation);
            return Err(error);
        }
    }
    Ok(())
}

/// `RegisterWithCapabilities(s identifier, u capabilities)`. The agent object path is not an
/// argument: `NetworkManager` calls back on the caller's unique name at `SECRET_AGENT_PATH`.
pub(super) fn secret_agent_registration_message() -> FlameResult<Message> {
    method_call(
        NETWORK_MANAGER_SERVICE,
        SECRET_AGENT_MANAGER_PATH,
        SECRET_AGENT_MANAGER_INTERFACE,
        REGISTER_WITH_CAPABILITIES,
    )
    .map(|message| message.append2(SECRET_AGENT_IDENTIFIER.to_owned(), 0_u32))
}
