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

/// Media keys that adjust the default audio endpoints: the three volume keys act on the default
/// output sink, `MicMute` on the default input source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaAudioKey {
    VolumeUp,
    VolumeDown,
    VolumeMute,
    MicMute,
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
/// must step from this record instead of re-reading the stale published level. Helper snapshots
/// that report other changes do not end the record: only a confirmation, a generation change or
/// the window does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PendingAudioTarget {
    id: u32,
    kind: AudioEndpointKind,
    target_volume: Option<u8>,
    target_muted: Option<bool>,
    set_at: Instant,
}

/// The volume or mute value an audio write sets, with its target. `None` for other actions.
#[must_use]
fn audio_write_parts(action: &SystemAction) -> Option<(AudioTarget, Option<u8>, Option<bool>)> {
    match action {
        SystemAction::SetVolume(action) => Some((action.target, Some(action.percent), None)),
        SystemAction::SetMute(action) => Some((action.target, None, Some(action.muted))),
        _ => None,
    }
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
        // A new backend generation (helper restart, reconnect) or a lost backend means a write sent
        // to the old one can never be confirmed, so its pending target is dropped.
        if unavailable
            || update.generation != self.snapshot.audio.generation
            || update.server_generation != self.snapshot.audio.server_generation
        {
            self.pending_audio = None;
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
        self.pending_audio = None;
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
        self.perform_action_at(action, expected_revision, Instant::now())
    }

    /// `perform_action` with an injected clock, so the pending-target window is deterministic.
    fn perform_action_at(
        &mut self,
        action: SystemAction,
        expected_revision: u64,
        now: Instant,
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
            | SystemAction::JoinHiddenWifi { generation, .. }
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
        if self.audio_write_is_noop(&action, now) {
            return Ok(());
        }
        // The endpoint value this write sends becomes the target the next key steps from. It is
        // recorded for every caller (keys, slider, IPC), so a slider write is not overridden by a
        // stale key target.
        let sent = audio_write_parts(&action).and_then(|(target, volume, muted)| match target {
            AudioTarget::Endpoint { id, kind } => Some((id, kind, volume, muted)),
            AudioTarget::Stream { .. } => None,
        });
        // Resolve the handler before copying the snapshot: the copy deep-clones every
        // String and Vec in the state, so it must not run when no provider can consume it.
        let Some(handler) = self.action_handler.as_mut() else {
            return Err(FlameError::new(
                ErrorCode::Unsupported,
                "system action provider is unavailable",
            ));
        };
        let result = handler(action, self.snapshot.clone());
        if result.is_ok()
            && let Some((id, kind, volume, muted)) = sent
        {
            self.record_pending_audio(id, kind, volume, muted, now);
        }
        result
    }

    /// True when `action` is a volume or mute write whose value equals the level its target already
    /// holds: the latest pending target while that is fresh (the provider's queue ends there), else
    /// the published level. An unknown target is never a no-op: the provider reports it.
    fn audio_write_is_noop(&self, action: &SystemAction, now: Instant) -> bool {
        let Some((target, volume, muted)) = audio_write_parts(action) else {
            return false;
        };
        let audio = &self.snapshot.audio;
        let (published_volume, published_muted) = match target {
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
        // Streams keep no pending record, so only an endpoint write can step from a pending target.
        let pending = match target {
            AudioTarget::Endpoint { id, kind } => self
                .pending_audio
                .filter(|pending| pending.matches(id, kind)),
            AudioTarget::Stream { .. } => None,
        };
        let (held_volume, held_muted) =
            audio_key_base(published_volume, published_muted, pending, now);
        volume.is_none_or(|percent| percent == held_volume)
            && muted.is_none_or(|requested| requested == held_muted)
    }

    /// Applies a media key to the default endpoint it targets (the output sink for the volume
    /// keys, the input source for `MicMute`) through `perform_action`, the same typed path the UI
    /// uses. The write is fenced by the current audio generation. With no default endpoint of that
    /// kind the key cannot be applied: that is an error, so the caller logs it instead of the key
    /// failing silently.
    /// `cap` is the live volume cap (`volume_cap_percent` of the shared setting).
    pub fn media_audio_key(&mut self, key: MediaAudioKey, cap: u8) -> FlameResult<()> {
        self.media_audio_key_at(key, cap, Instant::now())
    }

    /// `media_audio_key` with an injected clock, so the pending-target window is deterministic.
    fn media_audio_key_at(&mut self, key: MediaAudioKey, cap: u8, now: Instant) -> FlameResult<()> {
        let revision = self.snapshot.revision;
        let generation = self.snapshot.audio.generation;
        let server_generation = self.snapshot.audio.server_generation;
        let wanted = match key {
            MediaAudioKey::MicMute => AudioEndpointKind::Source,
            MediaAudioKey::VolumeUp | MediaAudioKey::VolumeDown | MediaAudioKey::VolumeMute => {
                AudioEndpointKind::Sink
            }
        };
        let Some(endpoint) = self
            .snapshot
            .audio
            .endpoints
            .iter()
            .find(|endpoint| endpoint.is_default && endpoint.kind == wanted)
        else {
            return Err(FlameError::new(
                ErrorCode::Unavailable,
                match wanted {
                    AudioEndpointKind::Sink => "no default audio output sink",
                    AudioEndpointKind::Source => "no default audio input source",
                },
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
        let action = match key {
            MediaAudioKey::VolumeUp | MediaAudioKey::VolumeDown => {
                let percent = stepped_volume(volume, key == MediaAudioKey::VolumeUp, cap);
                SystemAction::SetVolume(AudioVolumeAction {
                    target,
                    percent,
                    generation,
                    server_generation,
                })
            }
            MediaAudioKey::VolumeMute | MediaAudioKey::MicMute => {
                SystemAction::SetMute(AudioMuteAction {
                    target,
                    muted: !muted,
                    generation,
                    server_generation,
                })
            }
        };
        // `perform_action_at` records the endpoint value it sends as the pending target.
        self.perform_action_at(action, revision, now)
    }

    /// Keeps the absolute target of the last endpoint write within the pending window so the next
    /// press steps from it instead of the stale snapshot. The other field is carried over when the
    /// target and window still match, so an interleaved mute and volume stay consistent.
    fn record_pending_audio(
        &mut self,
        id: u32,
        kind: AudioEndpointKind,
        target_volume: Option<u8>,
        target_muted: Option<bool>,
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
            set_at: now,
        });
    }

    /// Drops a pending target once the helper's snapshot confirms it or it aged out, so a write
    /// that never landed cannot pin the UI. A snapshot that reports some other change does not end
    /// it: while the write is in flight that snapshot still shows the old level, and a key pressed
    /// then must step from the target, not from that level.
    fn reconcile_pending_audio(&mut self) {
        let Some(pending) = self.pending_audio else {
            return;
        };
        let confirmed = self
            .snapshot
            .audio
            .endpoints
            .iter()
            .find(|endpoint| pending.matches(endpoint.id, endpoint.kind))
            .is_some_and(|endpoint| pending.observed(endpoint));
        if confirmed || !pending.is_fresh(Instant::now()) {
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
        self.perform_action(action, revision)?;
        // The stepped level is the base of the next key and the level the OSD shows now. The device
        // report replaces it once the write completes.
        self.apply(
            |s| &mut s.brightness,
            BrightnessSnapshot {
                percent,
                ..brightness
            },
        );
        Ok(())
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
            | SystemAction::JoinHiddenWifi { .. }
    )
}

#[cfg(test)]
mod media_key_tests;

#[cfg(test)]
mod tests;
