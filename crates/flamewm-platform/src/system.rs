use std::time::{Duration, Instant};

use flamewm_api::system::{
    AudioEndpointKind, AudioEndpointSnapshot, AudioMuteAction, AudioSnapshot, AudioTarget,
    AudioVolumeAction, BrightnessAction, BrightnessSnapshot, MediaSnapshot, NetworkSnapshot,
    OutputBrightnessSnapshot, PowerSnapshot, ServiceAvailability, SystemAction, SystemSnapshot,
};
pub use flamewm_api::system::{BASE_VOLUME_PERCENT, MAX_VOLUME_PERCENT, volume_cap_percent};
use flamewm_api::{ErrorCode, FlameError, FlameResult};

pub type SystemActionHandler = Box<dyn FnMut(SystemAction, SystemSnapshot) -> FlameResult<()>>;

/// Volume change per media-key press, in percent.
pub const MEDIA_VOLUME_STEP: u8 = 5;
/// How long a sent audio target stays authoritative while the helper's snapshot is in flight.
const MEDIA_AUDIO_PENDING_TTL: Duration = Duration::from_millis(500);
/// Backlight change per brightness-key press, in percent.
pub const MEDIA_BRIGHTNESS_STEP: u8 = 5;
/// Highest backlight percent a brightness action may carry.
pub const MAX_BRIGHTNESS_PERCENT: u8 = 100;
/// Settings key of the "Raise maximum volume" toggle. The audio mixer, the volume OSD and
/// the WM media keys all read this one key; it is the only owner of the name.
pub const AUDIO_RAISE_MAXIMUM_KEY: &str = "audioRaiseMaximum";

/// Media keys that adjust the default output endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaAudioKey {
    VolumeUp,
    VolumeDown,
    VolumeMute,
}

/// Returns `current` moved one media-key step up or down, clamped to `0..=cap`.
/// An up step never lowers a level: a `current` already at or above `cap` is returned as is.
/// A down step never raises one: its result is at most `current`.
#[must_use]
pub fn stepped_volume(current: u8, up: bool, cap: u8) -> u8 {
    let cap = cap.min(MAX_VOLUME_PERCENT);
    if up {
        if current >= cap {
            return current;
        }
        current.saturating_add(MEDIA_VOLUME_STEP).min(cap)
    } else {
        current.saturating_sub(MEDIA_VOLUME_STEP).min(cap)
    }
}

/// Latest absolute audio target sent for one endpoint while its snapshot is still in flight.
/// The helper coalesces value requests to the newest absolute value per target, so a held key
/// must step from this record instead of re-reading the stale published level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PendingAudioTarget {
    id: u32,
    kind: AudioEndpointKind,
    target_volume: Option<u8>,
    target_muted: Option<bool>,
    revision: u64,
    set_at: Instant,
}

impl PendingAudioTarget {
    /// A record older than the window may belong to a write that never landed.
    fn is_fresh(self, now: Instant) -> bool {
        now.saturating_duration_since(self.set_at) <= MEDIA_AUDIO_PENDING_TTL
    }

    fn matches(self, id: u32, kind: AudioEndpointKind) -> bool {
        self.id == id && self.kind == kind
    }

    /// Whether the published endpoint now shows every value this record predicted.
    fn observed(self, endpoint: &AudioEndpointSnapshot) -> bool {
        self.target_volume
            .is_none_or(|volume| endpoint.volume_percent == volume)
            && self
                .target_muted
                .is_none_or(|muted| endpoint.muted == muted)
    }
}

/// Next volume/mute base for one media key: the pending target while it is fresh, otherwise the
/// published endpoint snapshot.
#[must_use]
fn audio_key_base(
    observed_volume: u8,
    observed_muted: bool,
    pending: Option<PendingAudioTarget>,
    now: Instant,
) -> (u8, bool) {
    match pending.filter(|pending| pending.is_fresh(now)) {
        Some(pending) => (
            pending.target_volume.unwrap_or(observed_volume),
            pending.target_muted.unwrap_or(observed_muted),
        ),
        None => (observed_volume, observed_muted),
    }
}

/// Media keys that adjust the panel backlight.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaBrightnessKey {
    Up,
    Down,
}

/// Returns `current` moved one brightness-key step up or down, clamped to `0..=100`.
#[must_use]
pub fn stepped_brightness(current: u8, up: bool) -> u8 {
    let current = current.min(MAX_BRIGHTNESS_PERCENT);
    if up {
        current
            .saturating_add(MEDIA_BRIGHTNESS_STEP)
            .min(MAX_BRIGHTNESS_PERCENT)
    } else {
        current.saturating_sub(MEDIA_BRIGHTNESS_STEP)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReconnectBackoff {
    attempt: u8,
    initial_ms: u64,
    maximum_ms: u64,
}

impl Default for ReconnectBackoff {
    fn default() -> Self {
        Self {
            attempt: 0,
            initial_ms: 250,
            maximum_ms: 30_000,
        }
    }
}

impl ReconnectBackoff {
    #[must_use]
    pub fn next_delay_ms(&mut self) -> u64 {
        let shift = u32::from(self.attempt.min(7));
        let delay = self
            .initial_ms
            .saturating_mul(1_u64 << shift)
            .min(self.maximum_ms);
        self.attempt = self.attempt.saturating_add(1);
        delay
    }

    pub fn reset(&mut self) {
        self.attempt = 0;
    }
}

/// True when any audio level in `audio` (main level, endpoint or stream) is above `cap`.
fn audio_exceeds_cap(audio: &AudioSnapshot, cap: u8) -> bool {
    audio.volume_percent > cap
        || audio
            .endpoints
            .iter()
            .any(|endpoint| endpoint.volume_percent > cap)
        || audio
            .streams
            .iter()
            .any(|stream| stream.volume_percent > cap)
}

/// Clamps every audio level in `audio` to `cap` and returns one `SetVolume(cap)` write per
/// endpoint or stream that was above it. The writes carry the snapshot's own generations.
fn clamp_audio_levels(audio: &mut AudioSnapshot, cap: u8) -> Vec<SystemAction> {
    let (generation, server_generation) = (audio.generation, audio.server_generation);
    let mut writes = Vec::new();
    audio.volume_percent = audio.volume_percent.min(cap);
    for endpoint in &mut audio.endpoints {
        if endpoint.volume_percent > cap {
            endpoint.volume_percent = cap;
            writes.push(SystemAction::SetVolume(AudioVolumeAction {
                target: AudioTarget::Endpoint {
                    id: endpoint.id,
                    kind: endpoint.kind,
                },
                percent: cap,
                generation,
                server_generation,
            }));
        }
    }
    for stream in &mut audio.streams {
        if stream.volume_percent > cap {
            stream.volume_percent = cap;
            writes.push(SystemAction::SetVolume(AudioVolumeAction {
                target: AudioTarget::Stream { id: stream.id },
                percent: cap,
                generation,
                server_generation,
            }));
        }
    }
    writes
}

#[derive(Default)]
pub struct SystemService {
    snapshot: SystemSnapshot,
    pulse_backoff: ReconnectBackoff,
    action_handler: Option<SystemActionHandler>,
    pending_audio: Option<PendingAudioTarget>,
    /// Mirror of the shared "raise maximum volume" setting. `false` (the default) caps every
    /// volume write at 100%, so no path can exceed the cap the setting allows.
    raise_maximum_volume: bool,
}

impl SystemService {
    #[must_use]
    pub fn snapshot(&self) -> &SystemSnapshot {
        &self.snapshot
    }

    /// Keeps the write cap in step with the shared setting; called on every settings commit.
    pub fn set_raise_maximum_volume(&mut self, raise: bool) {
        self.raise_maximum_volume = raise;
        let cap = self.volume_cap();
        if !audio_exceeds_cap(&self.snapshot.audio, cap) {
            return;
        }
        // A lowered cap clamps the levels already above it, once: the writes go out before the
        // snapshot is clamped, and the provider's next report then holds the cap.
        let mut audio = self.snapshot.audio.clone();
        let writes = clamp_audio_levels(&mut audio, cap);
        self.send_cap_writes(writes);
        self.apply(|s| &mut s.audio, audio);
    }

    /// Hands clamp writes straight to the provider. `perform_action` is not used here: its no-op
    /// check compares against the snapshot, which these writes exist to correct. A failed write
    /// leaves the level above the cap, and the next report clamps it again.
    fn send_cap_writes(&mut self, writes: Vec<SystemAction>) {
        if writes.is_empty() {
            return;
        }
        let Some(handler) = self.action_handler.as_mut() else {
            return;
        };
        let snapshot = self.snapshot.clone();
        for write in writes {
            let _ = handler(write, snapshot.clone());
        }
    }

    /// Highest volume a write may carry right now: 150 with the setting on, else 100.
    #[must_use]
    pub fn volume_cap(&self) -> u8 {
        volume_cap_percent(self.raise_maximum_volume)
    }

    /// Change counter of the whole snapshot. It moves only when a stored field changes, so a
    /// caller can skip a deep copy of the snapshot while the revision it last saw still holds.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.snapshot.revision
    }

    pub fn update_network(&mut self, update: NetworkSnapshot) -> bool {
        if update.generation < self.snapshot.network.generation {
            return false;
        }
        self.apply(|s| &mut s.network, update)
    }

    pub fn update_media(&mut self, update: MediaSnapshot) -> bool {
        if update.generation < self.snapshot.media.generation {
            return false;
        }
        self.apply(|s| &mut s.media, update)
    }

    pub fn update_power(&mut self, update: PowerSnapshot) -> bool {
        self.apply(|s| &mut s.power, update)
    }

    pub fn update_power_profiles(
        &mut self,
        update: flamewm_api::system::PowerProfilesSnapshot,
    ) -> bool {
        self.apply(|s| &mut s.power_profiles, update)
    }

    pub fn update_bluetooth(&mut self, update: flamewm_api::system::BluetoothSnapshot) -> bool {
        self.apply(|s| &mut s.bluetooth, update)
    }

    pub fn update_brightness(&mut self, update: BrightnessSnapshot) -> bool {
        if update.generation < self.snapshot.brightness.generation {
            return false;
        }
        self.apply(|s| &mut s.brightness, update)
    }

    pub fn update_output_brightness(&mut self, update: OutputBrightnessSnapshot) -> bool {
        self.apply(|s| &mut s.output_brightness, update)
    }

    pub fn update_audio(&mut self, update: AudioSnapshot) -> bool {
        let unavailable = update.availability == ServiceAvailability::Unavailable;
        // A fresh helper process restarts its Pulse generations at one, so an absent backend can
        // arrive below the generations of the last live snapshot. Unavailable still wins: keeping
        // the old snapshot would leave a muted or stale level on screen after a helper crash.
        if !unavailable
            && (update.generation < self.snapshot.audio.generation
                || update.server_generation < self.snapshot.audio.server_generation)
        {
            return false;
        }
        if update.availability == ServiceAvailability::Available {
            self.pulse_backoff.reset();
        }
        let mut update = if unavailable {
            // Keep generations monotonic for later writes and let apply dedupe repeated reports.
            AudioSnapshot {
                generation: self.snapshot.audio.generation,
                server_generation: self.snapshot.audio.server_generation,
                ..update
            }
        } else {
            update
        };
        // A provider level above the cap (set outside this app) is clamped for the UI and written
        // back once; the provider's following report then carries the cap.
        let writes = clamp_audio_levels(&mut update, self.volume_cap());
        let changed = self.apply(|s| &mut s.audio, update);
        self.send_cap_writes(writes);
        self.reconcile_pending_audio();
        changed
    }

    pub fn pulse_disconnected(&mut self) -> u64 {
        let generation = self.snapshot.audio.generation.saturating_add(1);
        let server_generation = self.snapshot.audio.server_generation.saturating_add(1);
        let update = AudioSnapshot {
            availability: ServiceAvailability::Unavailable,
            generation,
            server_generation,
            ..AudioSnapshot::default()
        };
        self.apply(|s| &mut s.audio, update);
        self.pulse_backoff.next_delay_ms()
    }

    pub fn set_action_handler(&mut self, handler: SystemActionHandler) {
        self.action_handler = Some(handler);
    }

    pub fn perform_action(
        &mut self,
        action: SystemAction,
        expected_revision: u64,
    ) -> FlameResult<()> {
        // Audio volume/mute writes are fenced by PulseAudio generation (checked
        // below), so repeated clicks before the next snapshot signal must not be
        // rejected by the whole-snapshot revision. Other actions stay revision-fenced.
        if !bypasses_revision_fence(&action) && expected_revision != self.snapshot.revision {
            return Err(FlameError::stale("stale system snapshot revision"));
        }
        // The cap is enforced here, on every writer (slider, keys, wheel, IPC): a write above
        // it is clamped to it, so a 130% request with the setting off lands at 100%.
        let mut action = action;
        if let SystemAction::SetVolume(volume) = &mut action {
            if volume.percent > MAX_VOLUME_PERCENT {
                return Err(FlameError::new(
                    ErrorCode::InvalidArgument,
                    "audio volume must be in 0..=150",
                ));
            }
            volume.percent = volume.percent.min(self.volume_cap());
        }
        match &action {
            SystemAction::SetVolume(action) => {
                self.validate_audio_generation(action.generation, action.server_generation)?;
            }
            SystemAction::SetMute(action) => {
                self.validate_audio_generation(action.generation, action.server_generation)?;
            }
            SystemAction::SetDefaultOutput(action) => {
                self.validate_audio_generation(action.generation, action.server_generation)?;
                if !self.snapshot.audio.endpoints.iter().any(|endpoint| {
                    endpoint.id == action.endpoint_id && endpoint.kind == AudioEndpointKind::Sink
                }) {
                    return Err(FlameError::new(
                        ErrorCode::InvalidArgument,
                        "audio output endpoint is unavailable",
                    ));
                }
            }
            SystemAction::SetDefaultInput(action) => {
                self.validate_audio_generation(action.generation, action.server_generation)?;
                if !self.snapshot.audio.endpoints.iter().any(|endpoint| {
                    endpoint.id == action.endpoint_id && endpoint.kind == AudioEndpointKind::Source
                }) {
                    return Err(FlameError::new(
                        ErrorCode::InvalidArgument,
                        "audio input endpoint is unavailable",
                    ));
                }
            }
            SystemAction::SetPowerProfile(profile) => {
                if !self.snapshot.power_profiles.tile_visible()
                    || !self.snapshot.power_profiles.profiles.contains(profile)
                {
                    return Err(FlameError::new(
                        ErrorCode::Unsupported,
                        "power profile is not offered by the service",
                    ));
                }
            }
            SystemAction::BluetoothDevice(action) => {
                if flamewm_api::system::BluetoothDeviceAction::new_on_adapter(
                    action.op,
                    &action.address,
                    &action.adapter,
                )
                .is_none()
                {
                    return Err(FlameError::new(
                        ErrorCode::InvalidArgument,
                        "invalid Bluetooth device address",
                    ));
                }
                if !matches!(action.op, flamewm_api::system::BluetoothDeviceOp::Pair) {
                    let bluetooth = &self.snapshot.bluetooth;
                    if !bluetooth.available || !bluetooth.powered {
                        return Err(FlameError::new(
                            ErrorCode::Unavailable,
                            "Bluetooth adapter is unavailable or powered off",
                        ));
                    }
                    let Some(device) = bluetooth.devices.iter().find(|device| {
                        device.address.eq_ignore_ascii_case(&action.address)
                            && (action.adapter.is_empty() || device.adapter == action.adapter)
                    }) else {
                        return Err(FlameError::new(
                            ErrorCode::NotFound,
                            "Bluetooth device is not present",
                        ));
                    };
                    if matches!(
                        action.op,
                        flamewm_api::system::BluetoothDeviceOp::SetTrusted(_)
                            | flamewm_api::system::BluetoothDeviceOp::Remove
                    ) && !device.paired
                    {
                        return Err(FlameError::new(
                            ErrorCode::Unsupported,
                            "only a paired Bluetooth device can be trusted or forgotten",
                        ));
                    }
                }
            }
            SystemAction::SetBrightness(action) => {
                if action.percent > MAX_BRIGHTNESS_PERCENT {
                    return Err(FlameError::new(
                        ErrorCode::InvalidArgument,
                        "backlight percent must be in 0..=100",
                    ));
                }
                if action.generation != self.snapshot.brightness.generation {
                    return Err(FlameError::stale("stale backlight generation"));
                }
            }
            SystemAction::SetOutputBrightness(action) => {
                if action.percent > MAX_BRIGHTNESS_PERCENT {
                    return Err(FlameError::new(
                        ErrorCode::InvalidArgument,
                        "output brightness percent must be in 0..=100",
                    ));
                }
            }
            SystemAction::ForgetWifiProfile { profile_path, .. }
            | SystemAction::SetWifiProfileAutoconnect { profile_path, .. }
                if !self
                    .snapshot
                    .network
                    .wifi_profiles
                    .iter()
                    .any(|profile| profile.path == *profile_path) =>
            {
                return Err(FlameError::new(
                    ErrorCode::NotFound,
                    "saved Wi-Fi profile was not found",
                ));
            }
            SystemAction::ConnectWifi { generation, .. }
            | SystemAction::SubmitNetworkSecret { generation, .. }
            | SystemAction::CancelNetworkSecret { generation, .. }
            | SystemAction::ForgetWifiProfile { generation, .. }
            | SystemAction::SetWifiProfileAutoconnect { generation, .. }
                if *generation != self.snapshot.network.generation =>
            {
                return Err(FlameError::stale("stale NetworkManager service generation"));
            }
            _ => {}
        }
        // A volume or mute request that asks for what the endpoint already holds changes nothing:
        // writing it would only make PulseAudio emit a refresh that wakes the shell and the volume
        // OSD for a level that did not move. Periodic same-value writes stop here.
        if self.audio_write_is_noop(&action, Instant::now()) {
            return Ok(());
        }
        // Resolve the handler before copying the snapshot: the copy deep-clones every
        // String and Vec in the state, so it must not run when no provider can consume it.
        let Some(handler) = self.action_handler.as_mut() else {
            return Err(FlameError::new(
                ErrorCode::Unsupported,
                "system action provider is unavailable",
            ));
        };
        handler(action, self.snapshot.clone())
    }

    /// True when `action` is a volume or mute write whose value equals the published level of its
    /// target. A fresh pending media-key target means a write is still in flight, so the published
    /// level is stale and nothing is treated as a no-op then. An unknown target is never a no-op:
    /// the provider reports it.
    fn audio_write_is_noop(&self, action: &SystemAction, now: Instant) -> bool {
        if self
            .pending_audio
            .is_some_and(|pending| pending.is_fresh(now))
        {
            return false;
        }
        let (target, volume, muted) = match action {
            SystemAction::SetVolume(action) => (action.target, Some(action.percent), None),
            SystemAction::SetMute(action) => (action.target, None, Some(action.muted)),
            _ => return false,
        };
        let audio = &self.snapshot.audio;
        let (held_volume, held_muted) = match target {
            AudioTarget::Endpoint { id, kind } => {
                match audio
                    .endpoints
                    .iter()
                    .find(|endpoint| endpoint.id == id && endpoint.kind == kind)
                {
                    Some(endpoint) => (endpoint.volume_percent, endpoint.muted),
                    None => return false,
                }
            }
            AudioTarget::Stream { id } => {
                match audio.streams.iter().find(|stream| stream.id == id) {
                    Some(stream) => (stream.volume_percent, stream.muted),
                    None => return false,
                }
            }
        };
        volume.is_none_or(|percent| percent == held_volume)
            && muted.is_none_or(|requested| requested == held_muted)
    }

    /// Applies a media key to the default output sink through `perform_action`,
    /// the same typed path the UI uses. The write is fenced by the current audio
    /// generation. With no default sink the key cannot be applied: that is an error, so the
    /// caller logs it instead of the key failing silently.
    /// `cap` is the live volume cap (`volume_cap_percent` of the shared setting).
    pub fn media_audio_key(&mut self, key: MediaAudioKey, cap: u8) -> FlameResult<()> {
        self.media_audio_key_at(key, cap, Instant::now())
    }

    /// `media_audio_key` with an injected clock, so the pending-target window is deterministic.
    fn media_audio_key_at(&mut self, key: MediaAudioKey, cap: u8, now: Instant) -> FlameResult<()> {
        let revision = self.snapshot.revision;
        let audio_revision = self.snapshot.audio.revision;
        let generation = self.snapshot.audio.generation;
        let server_generation = self.snapshot.audio.server_generation;
        let Some(endpoint) = self
            .snapshot
            .audio
            .endpoints
            .iter()
            .find(|endpoint| endpoint.is_default && endpoint.kind == AudioEndpointKind::Sink)
        else {
            return Err(FlameError::new(
                ErrorCode::Unavailable,
                "no default audio output sink",
            ));
        };
        // Copied out so the snapshot borrow ends before `perform_action` borrows `self` mutably.
        let (endpoint_id, endpoint_kind) = (endpoint.id, endpoint.kind);
        let (endpoint_volume, endpoint_muted) = (endpoint.volume_percent, endpoint.muted);
        let target = AudioTarget::Endpoint {
            id: endpoint_id,
            kind: endpoint_kind,
        };
        let pending = self
            .pending_audio
            .filter(|pending| pending.matches(endpoint_id, endpoint_kind));
        let (volume, muted) = audio_key_base(endpoint_volume, endpoint_muted, pending, now);
        let (target_volume, target_muted, action) = match key {
            MediaAudioKey::VolumeUp | MediaAudioKey::VolumeDown => {
                let percent = stepped_volume(volume, key == MediaAudioKey::VolumeUp, cap);
                (
                    Some(percent),
                    None,
                    SystemAction::SetVolume(AudioVolumeAction {
                        target,
                        percent,
                        generation,
                        server_generation,
                    }),
                )
            }
            MediaAudioKey::VolumeMute => {
                let muted = !muted;
                (
                    None,
                    Some(muted),
                    SystemAction::SetMute(AudioMuteAction {
                        target,
                        muted,
                        generation,
                        server_generation,
                    }),
                )
            }
        };
        self.perform_action(action, revision)?;
        self.record_pending_audio(
            endpoint_id,
            endpoint_kind,
            target_volume,
            target_muted,
            audio_revision,
            now,
        );
        Ok(())
    }

    /// Keeps the absolute target of the last key within the pending window so the next press
    /// steps from it instead of the stale snapshot. The other field is carried over when the
    /// target and window still match, so an interleaved mute and volume stay consistent.
    fn record_pending_audio(
        &mut self,
        id: u32,
        kind: AudioEndpointKind,
        target_volume: Option<u8>,
        target_muted: Option<bool>,
        revision: u64,
        now: Instant,
    ) {
        let carried = self
            .pending_audio
            .filter(|pending| pending.matches(id, kind) && pending.is_fresh(now));
        self.pending_audio = Some(PendingAudioTarget {
            id,
            kind,
            target_volume: target_volume.or(carried.and_then(|pending| pending.target_volume)),
            target_muted: target_muted.or(carried.and_then(|pending| pending.target_muted)),
            revision,
            set_at: now,
        });
    }

    /// Drops a pending target once the helper's snapshot confirms it, supersedes it with a new
    /// revision, or it aged out, so a write that never landed cannot pin the UI.
    fn reconcile_pending_audio(&mut self) {
        let Some(pending) = self.pending_audio else {
            return;
        };
        let audio = &self.snapshot.audio;
        let confirmed = audio
            .endpoints
            .iter()
            .find(|endpoint| pending.matches(endpoint.id, endpoint.kind))
            .is_some_and(|endpoint| pending.observed(endpoint));
        if confirmed || audio.revision != pending.revision || !pending.is_fresh(Instant::now()) {
            self.pending_audio = None;
        }
    }

    /// Applies a brightness key to the panel backlight through `perform_action`, the same
    /// typed path the settings UI uses. The write is fenced by the current backlight
    /// generation. With no backlight device the key cannot be applied: that is an error, so the
    /// caller logs it instead of the key failing silently.
    pub fn media_brightness_key(&mut self, key: MediaBrightnessKey) -> FlameResult<()> {
        let revision = self.snapshot.revision;
        let brightness = self.snapshot.brightness;
        if brightness.availability != ServiceAvailability::Available {
            return Err(FlameError::new(
                ErrorCode::Unavailable,
                "no backlight device",
            ));
        }
        let percent = stepped_brightness(brightness.percent, key == MediaBrightnessKey::Up);
        // A held key at the end of the range steps to the level already set: skip the backlight
        // write (a blocking logind call on X11) since nothing would change.
        if percent == brightness.percent.min(MAX_BRIGHTNESS_PERCENT) {
            return Ok(());
        }
        let action = SystemAction::SetBrightness(BrightnessAction {
            percent,
            generation: brightness.generation,
        });
        self.perform_action(action, revision)
    }

    /// Stores `update` into the field picked by `slot`; bumps the revision and returns true only on change.
    fn apply<T: PartialEq>(
        &mut self,
        slot: impl FnOnce(&mut SystemSnapshot) -> &mut T,
        update: T,
    ) -> bool {
        let field = slot(&mut self.snapshot);
        if *field == update {
            return false;
        }
        *field = update;
        self.snapshot.revision = self.snapshot.revision.saturating_add(1).max(1);
        true
    }

    fn validate_audio_generation(
        &self,
        generation: u64,
        server_generation: u64,
    ) -> FlameResult<()> {
        if generation != self.snapshot.audio.generation
            || server_generation != self.snapshot.audio.server_generation
        {
            return Err(FlameError::stale("stale PulseAudio generation"));
        }
        Ok(())
    }
}

/// Audio writes carry their own `PulseAudio` generation fences, so the
/// snapshot-wide revision is not required for them. Battery-menu visibility toggles
/// are idempotent and must not be rejected because power or CPU samples moved the revision.
#[must_use]
fn bypasses_revision_fence(action: &SystemAction) -> bool {
    // Network actions resolve their target from the provider's current snapshot (handed to the
    // handler below) or from the access-point path, and ConnectWifi keeps its own generation
    // fence. Rejecting them on the whole-snapshot revision made Scan/Connect/Disconnect fail
    // silently whenever any unrelated field (signal strength, power, audio) had moved.
    matches!(
        action,
        SystemAction::SetVolume(_)
            | SystemAction::SetMute(_)
            | SystemAction::SetDefaultOutput(_)
            | SystemAction::SetDefaultInput(_)
            | SystemAction::SetBrightness(_)
            | SystemAction::SetOutputBrightness(_)
            | SystemAction::SetPowerProfile(_)
            | SystemAction::BluetoothDevice(_)
            | SystemAction::BatteryMenuOpened
            | SystemAction::BatteryMenuClosed
            | SystemAction::Scan
            | SystemAction::Disconnect
            | SystemAction::ConnectKnown { .. }
            | SystemAction::ConnectWifi { .. }
    )
}

#[cfg(test)]
mod media_key_tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use flamewm_api::system::{AudioEndpointSnapshot, AudioStreamSnapshot, ServiceAvailability};

    use super::*;

    fn sink(id: u32, is_default: bool, volume: u8, muted: bool) -> AudioEndpointSnapshot {
        AudioEndpointSnapshot {
            id,
            kind: AudioEndpointKind::Sink,
            name: format!("sink{id}"),
            description: String::new(),
            volume_percent: volume,
            muted,
            is_default,
        }
    }

    fn service_with(
        endpoints: Vec<AudioEndpointSnapshot>,
    ) -> (SystemService, Rc<RefCell<Vec<SystemAction>>>) {
        service_with_raise(endpoints, false)
    }

    fn service_with_raise(
        endpoints: Vec<AudioEndpointSnapshot>,
        raise: bool,
    ) -> (SystemService, Rc<RefCell<Vec<SystemAction>>>) {
        let mut service = SystemService::default();
        service.set_raise_maximum_volume(raise);
        let update = AudioSnapshot {
            availability: ServiceAvailability::Available,
            generation: 4,
            server_generation: 9,
            endpoints,
            ..AudioSnapshot::default()
        };
        assert!(service.update_audio(update));
        let seen = Rc::new(RefCell::new(Vec::new()));
        let sink = Rc::clone(&seen);
        service.set_action_handler(Box::new(move |action, _snapshot| {
            sink.borrow_mut().push(action);
            Ok(())
        }));
        (service, seen)
    }

    #[test]
    fn same_value_volume_and_mute_requests_are_not_dispatched() {
        let (mut service, seen) = service_with(vec![sink(2, true, 40, false)]);
        let target = AudioTarget::Endpoint {
            id: 2,
            kind: AudioEndpointKind::Sink,
        };
        let volume = |percent| {
            SystemAction::SetVolume(AudioVolumeAction {
                target,
                percent,
                generation: 4,
                server_generation: 9,
            })
        };
        service.perform_action(volume(40), 0).expect("noop is ok");
        assert!(
            seen.borrow().is_empty(),
            "same volume must not reach the provider"
        );
        service
            .perform_action(volume(41), 0)
            .expect("change dispatches");
        assert_eq!(seen.borrow().len(), 1);
        let mute = |muted| {
            SystemAction::SetMute(AudioMuteAction {
                target,
                muted,
                generation: 4,
                server_generation: 9,
            })
        };
        service.perform_action(mute(false), 0).expect("noop is ok");
        assert_eq!(
            seen.borrow().len(),
            1,
            "same mute must not reach the provider"
        );
        service
            .perform_action(mute(true), 0)
            .expect("change dispatches");
        assert_eq!(seen.borrow().len(), 2);
    }

    #[test]
    fn step_moves_five_percent_and_clamps_to_0_through_150() {
        assert_eq!(stepped_volume(40, true, 150), 45);
        assert_eq!(stepped_volume(40, false, 150), 35);
        assert_eq!(stepped_volume(148, true, 150), 150);
        assert_eq!(stepped_volume(150, true, 150), 150);
        assert_eq!(stepped_volume(3, false, 150), 0);
        assert_eq!(stepped_volume(0, false, 150), 0);
    }

    #[test]
    fn up_above_the_cap_is_a_no_op_and_down_steps_from_the_current_level() {
        assert_eq!(stepped_volume(120, true, 100), 120);
        assert_eq!(stepped_volume(101, true, 100), 101);
        assert_eq!(stepped_volume(100, true, 100), 100);
        assert_eq!(stepped_volume(120, false, 100), 100);
        assert_eq!(stepped_volume(60, false, 100), 55);
    }

    #[test]
    fn stepping_up_never_lowers_and_stepping_down_never_raises_for_any_level_and_cap() {
        for cap in 0..=MAX_VOLUME_PERCENT {
            for current in 0..=u8::MAX {
                let up = stepped_volume(current, true, cap);
                assert!(up >= current, "up lowered {current} with cap {cap} to {up}");
                assert!(
                    up <= cap.max(current),
                    "up overshot {current}/{cap} to {up}"
                );
                let down = stepped_volume(current, false, cap);
                assert!(
                    down <= current,
                    "down raised {current} with cap {cap} to {down}"
                );
                assert!(down <= cap, "down left {down} above cap {cap}");
            }
        }
    }

    #[test]
    fn step_clamps_to_the_live_cap_when_raise_maximum_is_off() {
        let cap = volume_cap_percent(false);
        assert_eq!(stepped_volume(98, true, cap), 100);
        assert_eq!(stepped_volume(100, true, cap), 100);
        // Up never lowers a level already above the cap.
        assert_eq!(stepped_volume(120, true, cap), 120);
        assert_eq!(stepped_volume(120, false, cap), 100);
        assert_eq!(stepped_volume(60, false, cap), 55);
    }

    #[test]
    fn volume_cap_follows_the_shared_raise_maximum_value() {
        assert_eq!(AUDIO_RAISE_MAXIMUM_KEY, "audioRaiseMaximum");
        assert_eq!(volume_cap_percent(false), 100);
        assert_eq!(volume_cap_percent(true), 150);
    }

    #[test]
    fn volume_up_is_capped_at_100_without_raise_maximum() {
        let (mut service, seen) = service_with(vec![sink(2, true, 98, false)]);
        service
            .media_audio_key(MediaAudioKey::VolumeUp, volume_cap_percent(false))
            .expect("dispatch");
        assert!(matches!(
            seen.borrow().as_slice(),
            [SystemAction::SetVolume(AudioVolumeAction {
                percent: 100,
                ..
            })]
        ));
    }

    #[test]
    fn set_volume_above_the_cap_is_clamped_by_perform_action() {
        let (mut service, seen) = service_with(vec![sink(2, true, 50, false)]);
        let revision = service.snapshot().revision;
        let write = |service: &SystemService, percent: u8| {
            SystemAction::SetVolume(AudioVolumeAction {
                target: AudioTarget::Endpoint {
                    id: 2,
                    kind: AudioEndpointKind::Sink,
                },
                percent,
                generation: service.snapshot().audio.generation,
                server_generation: service.snapshot().audio.server_generation,
            })
        };
        // Setting off (the default): 130 lands at the 100 cap.
        let action = write(&service, 130);
        service
            .perform_action(action, revision)
            .expect("clamped write");
        assert!(matches!(
            seen.borrow().last(),
            Some(SystemAction::SetVolume(AudioVolumeAction {
                percent: 100,
                ..
            }))
        ));
        // Setting on: the same 130 is allowed, and 151 is still rejected outright.
        service.set_raise_maximum_volume(true);
        assert_eq!(service.volume_cap(), 150);
        let action = write(&service, 130);
        service
            .perform_action(action, revision)
            .expect("write up to 150");
        assert!(matches!(
            seen.borrow().last(),
            Some(SystemAction::SetVolume(AudioVolumeAction {
                percent: 130,
                ..
            }))
        ));
        let action = write(&service, 151);
        assert!(service.perform_action(action, revision).is_err());
    }

    #[test]
    fn volume_up_reaches_150_with_raise_maximum() {
        let (mut service, seen) = service_with_raise(vec![sink(2, true, 148, false)], true);
        service
            .media_audio_key(MediaAudioKey::VolumeUp, volume_cap_percent(true))
            .expect("dispatch");
        assert!(matches!(
            seen.borrow().as_slice(),
            [SystemAction::SetVolume(AudioVolumeAction {
                percent: 150,
                ..
            })]
        ));
    }

    #[test]
    fn lowering_the_cap_clamps_over_cap_levels_once_and_the_snapshot_never_exceeds_it() {
        let (mut service, seen) = service_with_raise(vec![sink(2, true, 130, false)], true);
        service.set_raise_maximum_volume(false);
        let write = SystemAction::SetVolume(AudioVolumeAction {
            target: AudioTarget::Endpoint {
                id: 2,
                kind: AudioEndpointKind::Sink,
            },
            percent: 100,
            generation: 4,
            server_generation: 9,
        });
        assert_eq!(seen.borrow().as_slice(), std::slice::from_ref(&write));
        assert_eq!(service.snapshot().audio.endpoints[0].volume_percent, 100);
        // Idempotent: a repeated commit with the same cap writes nothing more.
        service.set_raise_maximum_volume(false);
        assert_eq!(seen.borrow().len(), 1);
    }

    #[test]
    fn provider_level_above_the_cap_is_clamped_for_the_ui_and_written_back_once() {
        let (mut service, seen) = service_with(vec![sink(2, true, 40, false)]);
        let report = AudioSnapshot {
            availability: ServiceAvailability::Available,
            generation: 4,
            server_generation: 9,
            streams: vec![AudioStreamSnapshot {
                id: 7,
                volume_percent: 140,
                ..AudioStreamSnapshot::default()
            }],
            ..AudioSnapshot::default()
        };
        assert!(service.update_audio(report));
        assert_eq!(service.snapshot().audio.streams[0].volume_percent, 100);
        assert!(matches!(
            seen.borrow().as_slice(),
            [SystemAction::SetVolume(AudioVolumeAction {
                target: AudioTarget::Stream { id: 7 },
                percent: 100,
                ..
            })]
        ));
    }

    #[test]
    fn volume_up_dispatches_set_volume_with_generation_fence_on_default_sink() {
        let (mut service, seen) =
            service_with(vec![sink(1, false, 10, false), sink(2, true, 40, false)]);
        service
            .media_audio_key(MediaAudioKey::VolumeUp, MAX_VOLUME_PERCENT)
            .expect("dispatch");
        assert_eq!(
            seen.borrow().as_slice(),
            [SystemAction::SetVolume(AudioVolumeAction {
                target: AudioTarget::Endpoint {
                    id: 2,
                    kind: AudioEndpointKind::Sink
                },
                percent: 45,
                generation: 4,
                server_generation: 9,
            })]
        );
    }

    #[test]
    fn volume_down_at_zero_is_a_no_op_not_an_underflow() {
        // Already at 0: stepping down asks for 0 again, which changes nothing and is not written.
        let (mut service, seen) = service_with(vec![sink(2, true, 0, false)]);
        service
            .media_audio_key(MediaAudioKey::VolumeDown, MAX_VOLUME_PERCENT)
            .expect("no-op is ok");
        assert_eq!(seen.borrow().len(), 0);
    }

    #[test]
    fn mute_key_toggles_the_current_default_sink_state() {
        let (mut service, seen) = service_with(vec![sink(2, true, 40, true)]);
        service
            .media_audio_key(MediaAudioKey::VolumeMute, MAX_VOLUME_PERCENT)
            .expect("dispatch");
        assert!(matches!(
            seen.borrow().as_slice(),
            [SystemAction::SetMute(AudioMuteAction {
                muted: false,
                generation: 4,
                server_generation: 9,
                ..
            })]
        ));
    }

    #[test]
    fn backend_rejection_reaches_the_caller_as_an_error() {
        let (mut service, _seen) = service_with(vec![sink(2, true, 40, false)]);
        service.set_action_handler(Box::new(|_, _| {
            Err(FlameError::new(
                ErrorCode::IoFailure,
                "helper rejected write",
            ))
        }));
        let up = service.media_audio_key(MediaAudioKey::VolumeUp, MAX_VOLUME_PERCENT);
        let mute = service.media_audio_key(MediaAudioKey::VolumeMute, MAX_VOLUME_PERCENT);
        assert_eq!(up.expect_err("up").code, ErrorCode::IoFailure);
        assert_eq!(mute.expect_err("mute").code, ErrorCode::IoFailure);
    }

    #[test]
    fn no_default_sink_is_an_error_without_handler_call() {
        let (mut service, seen) = service_with(vec![sink(1, false, 40, false)]);
        let up = service.media_audio_key(MediaAudioKey::VolumeUp, MAX_VOLUME_PERCENT);
        let mute = service.media_audio_key(MediaAudioKey::VolumeMute, MAX_VOLUME_PERCENT);
        assert_eq!(
            up.expect_err("no default sink").code,
            ErrorCode::Unavailable
        );
        assert!(mute.is_err());
        assert_eq!(seen.borrow().len(), 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_audio_callback_from_old_server_generation_is_ignored() {
        let mut service = SystemService::default();
        let _ = service.pulse_disconnected();
        let accepted = service.update_audio(AudioSnapshot {
            availability: ServiceAvailability::Available,
            generation: 0,
            server_generation: 0,
            volume_percent: 90,
            ..AudioSnapshot::default()
        });
        assert!(!accepted);
    }

    #[test]
    fn backend_absent_report_clears_stale_muted_state_from_a_new_helper() {
        let mut service = SystemService::default();
        assert!(service.update_audio(AudioSnapshot {
            availability: ServiceAvailability::Available,
            generation: 4,
            server_generation: 4,
            muted: true,
            volume_percent: 60,
            ..AudioSnapshot::default()
        }));
        // A restarted helper reports Unavailable with generations starting over at one.
        assert!(service.update_audio(AudioSnapshot {
            availability: ServiceAvailability::Unavailable,
            generation: 1,
            server_generation: 1,
            ..AudioSnapshot::default()
        }));
        assert_eq!(
            service.snapshot().audio.availability,
            ServiceAvailability::Unavailable
        );
        assert!(!service.snapshot().audio.muted);
        assert_eq!(service.snapshot().audio.generation, 4);
        assert!(!service.update_audio(AudioSnapshot {
            availability: ServiceAvailability::Unavailable,
            generation: 2,
            server_generation: 2,
            ..AudioSnapshot::default()
        }));
    }

    #[test]
    fn failed_pulse_retries_do_not_republish_the_audio_snapshot() {
        let mut service = SystemService::default();
        let unavailable = |generation, server_generation| AudioSnapshot {
            availability: ServiceAvailability::Unavailable,
            generation,
            server_generation,
            ..AudioSnapshot::default()
        };
        assert!(service.update_audio(unavailable(1, 1)));
        let revision = service.snapshot.revision;
        assert!(!service.update_audio(unavailable(2, 2)));
        assert_eq!(service.snapshot.revision, revision);
        assert!(service.update_audio(AudioSnapshot {
            availability: ServiceAvailability::Available,
            generation: 3,
            server_generation: 3,
            volume_percent: 40,
            ..AudioSnapshot::default()
        }));
    }

    #[test]
    fn volume_and_mute_bypass_revision_fence_but_other_actions_do_not() {
        let volume = SystemAction::SetVolume(flamewm_api::system::AudioVolumeAction {
            target: flamewm_api::system::AudioTarget::Stream { id: 1 },
            percent: 40,
            generation: 0,
            server_generation: 0,
        });
        let mute = SystemAction::SetMute(flamewm_api::system::AudioMuteAction {
            target: flamewm_api::system::AudioTarget::Stream { id: 1 },
            muted: true,
            generation: 0,
            server_generation: 0,
        });
        assert!(bypasses_revision_fence(&volume));
        assert!(bypasses_revision_fence(&mute));
        assert!(!bypasses_revision_fence(&SystemAction::SetWifiEnabled(
            true
        )));
    }

    // REGRESSION: a Scan issued from a popup whose revision is stale must reach the
    // provider instead of failing with "stale system snapshot revision".
    // MUTATION: removing Scan from bypasses_revision_fence fails this test.
    #[test]
    fn scan_and_connect_bypass_revision_fence_and_reach_handler() {
        let mut service = SystemService::default();
        let calls = std::rc::Rc::new(std::cell::RefCell::new(0_u32));
        let seen = std::rc::Rc::clone(&calls);
        service.set_action_handler(Box::new(move |action, _| {
            assert!(matches!(action, SystemAction::Scan));
            *seen.borrow_mut() += 1;
            Ok(())
        }));
        let stale = service.snapshot().revision.wrapping_add(7);
        service
            .perform_action(SystemAction::Scan, stale)
            .expect("scan is not revision-fenced");
        assert_eq!(*calls.borrow(), 1);
    }

    // FAILURE PATH: a revision-fenced action (SetWifiEnabled) still rejects a stale revision
    // and never reaches the provider, so the fence itself is not removed.
    #[test]
    fn wifi_toggle_stays_revision_fenced() {
        let mut service = SystemService::default();
        let reached = std::rc::Rc::new(std::cell::Cell::new(false));
        let flag = std::rc::Rc::clone(&reached);
        service.set_action_handler(Box::new(move |_, _| {
            flag.set(true);
            Ok(())
        }));
        let stale = service.snapshot().revision.wrapping_add(7);
        let error = service
            .perform_action(SystemAction::SetWifiEnabled(true), stale)
            .expect_err("stale wifi toggle must fail");
        assert_eq!(error.code, ErrorCode::StaleRevision);
        assert!(!reached.get());
    }

    #[test]
    fn power_update_bumps_revision_only_on_change() {
        let mut service = SystemService::default();
        let update = PowerSnapshot {
            available: ServiceAvailability::Available,
            present: true,
            percent: 87,
            ..PowerSnapshot::default()
        };
        assert!(service.update_power(update));
        assert_eq!(service.snapshot().revision, 1);
        assert!(!service.update_power(update));
        assert_eq!(service.snapshot().revision, 1);
    }

    #[test]
    fn power_profile_action_requires_an_offered_profile_and_bypasses_revision_fence() {
        use flamewm_api::system::{PowerProfile, PowerProfilesSnapshot};
        let mut service = SystemService::default();
        let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let sink = std::rc::Rc::clone(&seen);
        service.set_action_handler(Box::new(move |action, _| {
            sink.borrow_mut().push(action);
            Ok(())
        }));
        let stale = service.snapshot().revision.wrapping_add(7);
        // Service absent: no profile is offered, so the action is refused before the handler.
        assert!(
            service
                .perform_action(SystemAction::SetPowerProfile(PowerProfile::Balanced), stale)
                .is_err()
        );
        assert_eq!(seen.borrow().len(), 0);

        let _ = service.update_power_profiles(PowerProfilesSnapshot {
            available: true,
            active: Some(PowerProfile::Balanced),
            profiles: vec![PowerProfile::PowerSaver, PowerProfile::Balanced],
        });
        let stale = service.snapshot().revision.wrapping_add(7);
        assert!(
            service
                .perform_action(
                    SystemAction::SetPowerProfile(PowerProfile::Performance),
                    stale
                )
                .is_err()
        );
        service
            .perform_action(
                SystemAction::SetPowerProfile(PowerProfile::PowerSaver),
                stale,
            )
            .expect("offered profile is not revision-fenced");
        assert_eq!(
            seen.borrow().as_slice(),
            [SystemAction::SetPowerProfile(PowerProfile::PowerSaver)]
        );
    }

    #[test]
    fn bluetooth_device_action_bypasses_revision_fence_and_reaches_handler() {
        use flamewm_api::system::{BluetoothDeviceAction, BluetoothDeviceOp};
        let mut service = SystemService::default();
        let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let sink = std::rc::Rc::clone(&seen);
        service.set_action_handler(Box::new(move |action, _| {
            sink.borrow_mut().push(action);
            Ok(())
        }));
        let action = SystemAction::BluetoothDevice(
            BluetoothDeviceAction::new(BluetoothDeviceOp::Pair, "AA:BB:CC:DD:EE:FF")
                .expect("valid address"),
        );
        let stale = service.snapshot().revision.wrapping_add(7);
        service
            .perform_action(action.clone(), stale)
            .expect("bluetooth write is not revision-fenced");
        assert_eq!(seen.borrow().as_slice(), [action]);
    }

    #[test]
    fn vpn_connection_is_revision_fenced_and_reaches_handler_when_current() {
        let mut service = SystemService::default();
        let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let sink = std::rc::Rc::clone(&seen);
        service.set_action_handler(Box::new(move |action, _| {
            sink.borrow_mut().push(action);
            Ok(())
        }));
        let action = SystemAction::VpnConnection(flamewm_api::system::VpnConnectionAction {
            op: flamewm_api::system::VpnConnectionOp::Activate,
            uuid: flamewm_api::system::VpnConnectionUuid::new(
                "3f1c2d4e-5a6b-4c7d-8e9f-0a1b2c3d4e5f",
            )
            .expect("valid uuid"),
        });
        let stale = service.snapshot().revision.wrapping_add(7);
        assert!(service.perform_action(action.clone(), stale).is_err());
        assert_eq!(seen.borrow().len(), 0);
        let current = service.snapshot().revision;
        service
            .perform_action(action.clone(), current)
            .expect("current revision reaches handler");
        assert_eq!(seen.borrow().as_slice(), [action]);
    }

    #[test]
    fn battery_menu_actions_bypass_revision_fence_but_still_reach_handler() {
        let mut service = SystemService::default();
        let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let sink = std::rc::Rc::clone(&seen);
        service.set_action_handler(Box::new(move |action, _| {
            sink.borrow_mut().push(action);
            Ok(())
        }));
        let _ = service.update_power(PowerSnapshot {
            percent: 50,
            ..PowerSnapshot::default()
        });
        let stale = service.snapshot().revision.wrapping_add(7);
        service
            .perform_action(SystemAction::BatteryMenuOpened, stale)
            .expect("menu open is not revision-fenced");
        assert_eq!(seen.borrow().as_slice(), [SystemAction::BatteryMenuOpened]);
    }

    #[test]
    fn reconnect_backoff_is_bounded() {
        let mut backoff = ReconnectBackoff::default();
        let mut last = 0;
        for _ in 0..32 {
            last = backoff.next_delay_ms();
        }
        assert_eq!(last, 30_000);
    }

    #[test]
    fn revision_changes_only_for_logical_snapshot_changes() {
        let mut service = SystemService::default();
        let update = NetworkSnapshot {
            generation: 1,
            ..NetworkSnapshot::default()
        };
        assert!(service.update_network(update.clone()));
        assert_eq!(service.snapshot().revision, 1);
        assert!(!service.update_network(update));
        assert_eq!(service.snapshot().revision, 1);
    }

    #[test]
    fn action_rejects_stale_revision_before_missing_provider() {
        let mut service = SystemService::default();
        let error = service
            .perform_action(SystemAction::SetWifiEnabled(true), 1)
            .expect_err("stale action must fail");
        assert_eq!(error.code, ErrorCode::StaleRevision);
    }

    #[test]
    fn brightness_step_moves_five_percent_and_clamps_to_0_through_100() {
        assert_eq!(stepped_brightness(0, false), 0);
        assert_eq!(stepped_brightness(3, false), 0);
        assert_eq!(stepped_brightness(40, true), 45);
        assert_eq!(stepped_brightness(40, false), 35);
        assert_eq!(stepped_brightness(98, true), 100);
        assert_eq!(stepped_brightness(100, true), 100);
        assert_eq!(stepped_brightness(250, true), 100);
        assert_eq!(stepped_brightness(250, false), 95);
    }

    fn service_with_brightness(
        percent: u8,
        availability: ServiceAvailability,
        generation: u64,
    ) -> (
        SystemService,
        std::rc::Rc<std::cell::RefCell<Vec<SystemAction>>>,
    ) {
        let mut service = SystemService::default();
        assert!(service.update_brightness(BrightnessSnapshot {
            availability,
            generation,
            percent,
        }));
        let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let sink = std::rc::Rc::clone(&seen);
        service.set_action_handler(Box::new(move |action, _| {
            sink.borrow_mut().push(action);
            Ok(())
        }));
        (service, seen)
    }

    #[test]
    fn brightness_key_dispatches_the_stepped_percent_with_the_current_generation() {
        let (mut service, seen) = service_with_brightness(40, ServiceAvailability::Available, 6);
        service
            .media_brightness_key(MediaBrightnessKey::Up)
            .expect("dispatch");
        assert_eq!(
            seen.borrow().as_slice(),
            [SystemAction::SetBrightness(BrightnessAction {
                percent: 45,
                generation: 6,
            })]
        );
    }

    #[test]
    fn brightness_key_without_a_device_is_unavailable_and_dispatches_nothing() {
        let (mut service, seen) = service_with_brightness(40, ServiceAvailability::Unavailable, 0);
        let error = service
            .media_brightness_key(MediaBrightnessKey::Down)
            .expect_err("no backlight");
        assert_eq!(error.code, ErrorCode::Unavailable);
        assert_eq!(seen.borrow().len(), 0);
    }

    #[test]
    fn brightness_generation_fence_rejects_a_stale_action() {
        let (mut service, _seen) = service_with_brightness(40, ServiceAvailability::Available, 6);
        let stale = SystemAction::SetBrightness(BrightnessAction {
            percent: 45,
            generation: 5,
        });
        let error = service
            .perform_action(stale, service.snapshot().revision)
            .expect_err("stale generation must fail");
        assert_eq!(error.code, ErrorCode::StaleRevision);
    }

    #[test]
    fn brightness_action_rejects_percent_above_100() {
        let (mut service, _seen) = service_with_brightness(40, ServiceAvailability::Available, 6);
        let error = service
            .perform_action(
                SystemAction::SetBrightness(BrightnessAction {
                    percent: 101,
                    generation: 6,
                }),
                service.snapshot().revision,
            )
            .expect_err("out-of-range percent must fail");
        assert_eq!(error.code, ErrorCode::InvalidArgument);
    }

    #[test]
    fn brightness_update_is_ignored_from_an_older_generation() {
        let mut service = SystemService::default();
        assert!(service.update_brightness(BrightnessSnapshot {
            availability: ServiceAvailability::Available,
            generation: 3,
            percent: 70,
        }));
        assert!(!service.update_brightness(BrightnessSnapshot {
            availability: ServiceAvailability::Available,
            generation: 2,
            percent: 10,
        }));
        assert_eq!(service.snapshot().brightness.percent, 70);
    }
}
