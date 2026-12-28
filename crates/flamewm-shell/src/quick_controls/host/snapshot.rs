use super::*;
use flamewm_api::system::MAX_WIFI_SECRET_BYTES;

/// Ephemeral Wi-Fi password buffer. Debug prints only its length, and clearing or dropping it
/// wipes the whole allocation like the polkit password field. The value never leaves the helper
/// except through the redacted `SubmitNetworkSecret` action.
#[derive(Clone, Default)]
pub struct NetworkSecret(String);

impl NetworkSecret {
    pub fn push_str(&mut self, text: &str) {
        if self.0.capacity() - self.0.len() >= text.len() {
            self.0.push_str(text);
            return;
        }
        // Growing reallocates and leaves the old bytes in the freed block. Copy into a new
        // buffer, then wipe the old one.
        let mut grown =
            String::with_capacity((self.0.len() + text.len()).max(self.0.capacity() * 2));
        grown.push_str(&self.0);
        grown.push_str(text);
        self.clear();
        self.0 = grown;
    }

    pub fn pop(&mut self) {
        if self.0.pop().is_none() {
            return;
        }
        // `String::pop` leaves the removed bytes in the spare capacity. Move the rest into a fresh
        // buffer; `clear` wipes the old allocation, spare bytes included.
        let mut kept = String::with_capacity(self.0.capacity());
        kept.push_str(&self.0);
        self.clear();
        self.0 = kept;
    }

    /// Appends typed or pasted text while the total stays within `MAX_WIFI_SECRET_BYTES`. Only
    /// whole characters are taken, so the buffer stays valid UTF-8. Returns whether anything was
    /// appended.
    pub fn push_within_limit(&mut self, text: &str) -> bool {
        let room = MAX_WIFI_SECRET_BYTES.saturating_sub(self.0.len());
        let mut end = 0;
        for (index, ch) in text.char_indices() {
            let next = index + ch.len_utf8();
            if next > room {
                break;
            }
            end = next;
        }
        if end == 0 {
            return false;
        }
        self.push_str(&text[..end]);
        true
    }

    pub fn clear(&mut self) {
        flamewm_api::system::wipe_secret_string(&mut self.0);
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::ops::Deref for NetworkSecret {
    type Target = str;

    fn deref(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for NetworkSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "NetworkSecret {{ len: {} }}", self.0.len())
    }
}

impl Drop for NetworkSecret {
    fn drop(&mut self) {
        self.clear();
    }
}

/// Snapshot projection for the helper: one [`ControlClient`] fetch round over the System domain
/// plus the read-only desktop-entry catalog that resolves audio stream identity. The password
/// buffer masks itself in Debug and travels only through the redacted `SubmitNetworkSecret`
/// action, never through the helper protocol.
#[derive(Debug, Clone)]
pub struct QuickControlSnapshot {
    pub system: std::rc::Rc<flamewm_api::system::SystemSnapshot>,
    /// Desktop-entry catalog used to give each playback stream its real app name and icon.
    pub applications: Vec<flamewm_api::applications::DesktopApplication>,
    pub audio_tab: AudioTab,
    pub audio_settings: AudioSettings,
    /// Audio row whose slider holds the pointer (press..release).
    pub audio_drag_slot: Option<usize>,
    pub(crate) equalizer: super::equalizer::EqualizerUi,
    /// When the last audio drag write was handed to the mutation queue (30 ms write gate).
    pub audio_drag_sent_at: Option<std::time::Instant>,
    /// Newest drag value held back by the write gate; sent on the next due motion or on release.
    pub audio_drag_pending: Option<ControlRequest>,
    /// Audio row-list scroll offset in px, moved by wheel `scroll` events.
    pub audio_scroll_offset: u32,
    /// Audio row holding keyboard focus (Tab/Shift+Tab, arrows); cleared when the audio popup closes.
    pub audio_focus_slot: Option<usize>,
    /// Power-card stop holding keyboard focus (Tab/Shift+Tab); cleared when the battery card closes.
    pub power_focus: Option<usize>,
    /// Wi-Fi row holding keyboard focus (Tab, Up/Down); cleared when the network card closes.
    pub network_focus: Option<usize>,
    /// Row id and percent of the last key-driven slider request; cleared with the focus.
    pub audio_key_base: Option<(String, u8)>,
    /// Row id and time of the last unmute sent before a slider write, so a drag unmutes once.
    pub audio_unmute_sent: Option<(String, std::time::Instant)>,
    /// Row id, target mute state and time of the last `m` key write. A second `m` within the
    /// retry gap toggles from this target, not from the projected state that still lags it.
    pub audio_mute_sent: Option<(String, bool, std::time::Instant)>,
    pub network_query: NetworkQuery,
    pub network_scroll_offset: u32,
    pub network_secret_masked_len: usize,
    /// Ephemeral helper-only editor value; never projected except as a mask.
    pub network_secret: NetworkSecret,
    pub network_secret_request: Option<(u64, u64)>,
    pub network_secret_focused: bool,
    pub network_filter_focused: bool,
    pub network_secret_error: bool,
    pub network_secret_submit_id: Option<u64>,
    /// The hidden-network dialog is open. Its password draft is `network_secret`; the name is below.
    pub network_hidden_join: bool,
    /// Network name typed into the hidden-network dialog. Cleared whenever that dialog closes.
    pub network_hidden_ssid: String,
    /// Last failed popup network action, shown in the popup until the next success.
    pub network_action_error: Option<String>,
    /// Saved profile awaiting the user's second Forget activation.
    pub network_forget_confirmation: Option<(String, u64)>,
    pub bluetooth_page: crate::projection::BluetoothPage,
    /// Paired device object path and system revision awaiting the second Forget activation.
    pub bluetooth_forget_confirmation: Option<(String, u64)>,
    /// A Bluetooth discovery start was enqueued this visibility episode and no
    /// snapshot has confirmed it yet; suppresses duplicate starts while in flight.
    pub bluetooth_discovery_requested: bool,
    /// When the last Bluetooth discovery start was accepted by the mutation queue.
    /// Owned by the snapshot itself, so separate helper instances and snapshot
    /// replacements never share a fence through pointer identity.
    pub bluetooth_start_enqueued_at: Option<std::time::Instant>,
    /// When the last Bluetooth discovery stop was accepted by the mutation queue. Fences
    /// repeated stops while the snapshot still reports discovering; cleared by a start.
    pub bluetooth_stop_enqueued_at: Option<std::time::Instant>,
    /// Access point whose ">" details row is expanded (AP path identity).
    pub network_details_path: Option<String>,
    /// Presentation settings for the shared menu background and popup backdrop.
    pub settings: SettingsSnapshot,
    /// Clock calendar view state; changed only by `calendar.*` actions.
    pub calendar: crate::calendar::CalendarState,
    /// Main-shell weather view (settings + state), replaced by `Command::Weather`.
    pub weather: WeatherFeed,
    /// Location picked locally whose authoritative feed has not arrived yet. Feeds for any
    /// other location are pre-pick replays and are dropped until one matches.
    pub awaiting_weather_location: Option<flamewm_weather::weather::WeatherLocation>,
    /// Location picker session in this popup.
    pub weather_search: LocationSearch,
}

impl QuickControlSnapshot {
    /// Every field at its default around `system`.
    #[must_use]
    pub fn new(system: flamewm_api::system::SystemSnapshot) -> Self {
        Self {
            system: std::rc::Rc::new(system),
            applications: Vec::new(),
            audio_tab: AudioTab::default(),
            audio_settings: AudioSettings::default(),
            audio_drag_slot: None,
            equalizer: super::equalizer::EqualizerUi::load(),
            audio_drag_sent_at: None,
            audio_drag_pending: None,
            audio_scroll_offset: 0,
            audio_focus_slot: None,
            power_focus: None,
            network_focus: None,
            audio_key_base: None,
            audio_unmute_sent: None,
            audio_mute_sent: None,
            network_query: NetworkQuery::default(),
            network_scroll_offset: 0,
            calendar: crate::calendar::CalendarState::for_today(crate::projection::local_date()),
            weather: WeatherFeed::default(),
            awaiting_weather_location: None,
            weather_search: LocationSearch::default(),
            network_secret_masked_len: 0,
            network_secret: NetworkSecret::default(),
            network_secret_request: None,
            network_secret_focused: false,
            network_filter_focused: false,
            network_secret_error: false,
            network_secret_submit_id: None,
            network_hidden_join: false,
            network_hidden_ssid: String::new(),
            network_action_error: None,
            network_forget_confirmation: None,
            bluetooth_page: crate::projection::BluetoothPage::default(),
            bluetooth_forget_confirmation: None,
            bluetooth_discovery_requested: false,
            bluetooth_start_enqueued_at: None,
            bluetooth_stop_enqueued_at: None,
            network_details_path: None,
            settings: SettingsSnapshot::new(0),
        }
    }

    /// Latches a locally picked location until its authoritative feed arrives. While latched,
    /// [`Self::apply_weather_feed`] drops feeds for any other location: they were built before
    /// the pick was persisted and would otherwise overwrite it.
    pub fn await_weather_location(&mut self, location: flamewm_weather::weather::WeatherLocation) {
        self.awaiting_weather_location = Some(location);
    }

    /// Replaces the popup's weather view. A changed location or enabled flag ends the picker session.
    /// While a pick is latched, a feed for a different location is ignored entirely.
    pub fn apply_weather_feed(&mut self, feed: WeatherFeed) {
        if let Some(awaiting) = self.awaiting_weather_location.take() {
            if feed.settings.location.as_ref() != Some(&awaiting) {
                self.awaiting_weather_location = Some(awaiting);
                return;
            }
        }
        if feed.settings.location != self.weather.settings.location
            || feed.settings.enabled != self.weather.settings.enabled
        {
            self.weather_search.reset();
        }
        self.weather = feed;
    }

    /// Startup fetch on the drawing thread: a stuck control service must not stall the host for
    /// the default 10 s, so the call is bounded to 250 ms.
    pub fn load(client: &ControlClient) -> Result<Self, HostError> {
        let system = fetch_system(client)?;
        let mut snapshot = Self::new(system);
        // Audio rows resolve app display names and icons from the desktop-entry catalog. This
        // is additive to the system fetch: a slow or unavailable catalog only degrades audio
        // labels to their proplist identity, never blocks the popup on the default 10 s call.
        if let Some(applications) = fetch_applications(client) {
            snapshot.applications = applications;
        }
        Ok(snapshot)
    }

    pub fn refresh_settings(&mut self, client: &ControlClient) {
        if let Some(snapshot) = fetch_settings(client) {
            self.store_settings(snapshot);
        }
    }

    /// The snapshot [`Self::from_fetch`] builds from one [`SnapshotFetch`]: the state `load` and
    /// `refresh_settings` produce, with no client needed on the calling thread.
    #[must_use]
    pub(crate) fn from_fetch(fetch: SnapshotFetch) -> Self {
        let mut snapshot = Self::new(fetch.system);
        if let Some(applications) = fetch.applications {
            snapshot.applications = applications;
        }
        if let Some(settings) = fetch.settings {
            snapshot.store_settings(settings);
        }
        snapshot
    }

    /// Stores one settings snapshot: presentation for the shared menu background and the
    /// audio tab/settings projection. A stale or duplicate delivery is ignored, so a late
    /// reply cannot roll back a newer snapshot already delivered by a signal.
    pub fn store_settings(&mut self, snapshot: SettingsSnapshot) -> bool {
        if snapshot.revision < self.settings.revision || snapshot == self.settings {
            return false;
        }
        if let Some(SettingValue::Boolean(raise)) = snapshot.values.get(AudioSettings::SETTINGS_KEY)
        {
            self.audio_settings.raise_maximum = *raise;
        }
        self.settings = snapshot;
        // A genuinely newer settings snapshot is authoritative: release a pick latch so an
        // external change is never suppressed forever by a feed that will not arrive.
        self.awaiting_weather_location = None;
        true
    }
}

/// Everything one snapshot reload fetches over the request bus. It holds plain data only, so a worker
/// thread can send it back to the reactor; [`QuickControlSnapshot`] shares its system snapshot through
/// an `Rc` and cannot cross threads.
pub(crate) struct SnapshotFetch {
    system: flamewm_api::system::SystemSnapshot,
    applications: Option<Vec<flamewm_api::applications::DesktopApplication>>,
    settings: Option<SettingsSnapshot>,
}

impl SnapshotFetch {
    /// Blocking: call it off the reactor thread. Each call is bounded like `load` and `refresh_settings`.
    pub(crate) fn fetch(client: &ControlClient) -> Result<Self, HostError> {
        Ok(Self {
            system: fetch_system(client)?,
            applications: fetch_applications(client),
            settings: fetch_settings(client),
        })
    }
}

/// The system snapshot call of `load`: a failure is an error, since the popup has nothing to show without it.
fn fetch_system(client: &ControlClient) -> Result<flamewm_api::system::SystemSnapshot, HostError> {
    match client.call_with_timeout(
        &ControlRequest::GetSystem,
        std::time::Duration::from_millis(250),
    ) {
        Ok(flamewm_control_core::ControlResponse::System(system)) => Ok(system),
        Ok(response) => Err(HostError::Control(format!(
            "GetSystem returned {response:?}"
        ))),
        Err(error) => Err(HostError::Control(format!(
            "GetSystem failed: {}",
            error.message
        ))),
    }
}

/// The desktop-entry catalog call. Optional: a missing catalog only degrades audio labels.
fn fetch_applications(
    client: &ControlClient,
) -> Option<Vec<flamewm_api::applications::DesktopApplication>> {
    match client.call_with_timeout(
        &ControlRequest::GetApplications,
        std::time::Duration::from_millis(250),
    ) {
        Ok(flamewm_control_core::ControlResponse::Applications(applications)) => Some(applications),
        _ => None,
    }
}

fn fetch_settings(client: &ControlClient) -> Option<SettingsSnapshot> {
    match client.call_with_timeout(
        &ControlRequest::GetSettings,
        std::time::Duration::from_millis(250),
    ) {
        Ok(flamewm_control_core::ControlResponse::Settings(snapshot)) => Some(snapshot),
        _ => None,
    }
}

/// Applies one delivered settings signal on the reactor thread. No control client is
/// constructed here: the payload itself is the whole update.
pub(crate) fn apply_settings_signal(
    state: &std::rc::Rc<std::cell::RefCell<HostState>>,
    snapshot: SettingsSnapshot,
) -> bool {
    let mut host = state.borrow_mut();
    if !host.snapshot.store_settings(snapshot) {
        return false;
    }
    let HostState {
        snapshot: current,
        cursor_theme,
        ..
    } = &mut *host;
    apply_settings_presentation(&current.settings, cursor_theme);
    true
}

/// Live presentation from an already-loaded snapshot; runs on the thread owning the windows.
pub(crate) fn apply_settings_presentation(
    settings: &SettingsSnapshot,
    cursor_theme: &mut crate::cursor_theme::CursorThemeSync,
) {
    flamewm_ui_x11::apply_render_acceleration(settings);
    cursor_theme.sync_snapshot(settings);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_signal_application_is_fenced_by_typed_revision() {
        // A slow or missing service never supplies a client here: only the delivered payload
        // decides, and an older one must not roll back the live snapshot on open.
        let mut snapshot = QuickControlSnapshot::new(Default::default());
        assert!(snapshot.store_settings(SettingsSnapshot::new(4)));
        assert!(!snapshot.store_settings(SettingsSnapshot::new(3)));
        assert!(!snapshot.store_settings(SettingsSnapshot::new(4)));
        assert!(snapshot.store_settings(SettingsSnapshot::new(5)));
        assert_eq!(snapshot.settings.revision, 5);
    }

    #[test]
    fn a_reload_fetch_carries_its_settings_into_the_snapshot() {
        let fetch = SnapshotFetch {
            system: Default::default(),
            applications: Some(Vec::new()),
            settings: Some(SettingsSnapshot::new(7)),
        };
        let snapshot = QuickControlSnapshot::from_fetch(fetch);
        assert_eq!(snapshot.settings.revision, 7);
    }

    #[test]
    fn network_secret_edits_keep_characters_in_order_across_growth() {
        let mut secret = NetworkSecret::default();
        secret.push_str("ab");
        secret.push_str("é€");
        secret.pop();
        secret.push_str("xyz0123456789");
        assert_eq!(secret.as_str(), "abéxyz0123456789");
        secret.pop();
        secret.pop();
        assert_eq!(secret.as_str(), "abéxyz01234567");
        secret.clear();
        assert!(secret.is_empty());
        secret.pop();
        assert!(secret.is_empty());
    }

    #[test]
    fn typed_secret_stops_at_the_byte_cap_on_whole_characters() {
        let mut secret = NetworkSecret::default();
        assert!(secret.push_within_limit(&"a".repeat(MAX_WIFI_SECRET_BYTES - 2)));
        assert!(secret.push_within_limit("é"));
        assert_eq!(secret.len(), MAX_WIFI_SECRET_BYTES);
        assert!(!secret.push_within_limit("x"));
        assert_eq!(secret.len(), MAX_WIFI_SECRET_BYTES);

        let mut near_full = NetworkSecret::default();
        assert!(near_full.push_within_limit(&"a".repeat(MAX_WIFI_SECRET_BYTES - 1)));
        assert!(!near_full.push_within_limit("é"));
        assert_eq!(near_full.len(), MAX_WIFI_SECRET_BYTES - 1);

        let mut short = NetworkSecret::default();
        assert!(short.push_within_limit("ab"));
        assert!(short.push_within_limit("cdé"));
        assert_eq!(short.as_str(), "abcdé");
        assert!(!short.push_within_limit(""));
    }
}
