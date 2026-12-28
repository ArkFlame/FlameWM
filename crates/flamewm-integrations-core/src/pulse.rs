use flamewm_api::system::{
    AudioEndpointKind, AudioEndpointSnapshot, AudioMuteAction, AudioSnapshot, AudioStreamSnapshot,
    AudioTarget, AudioVolumeAction, MAX_VOLUME_PERCENT, ServiceAvailability,
};
use std::time::{Duration, Instant};

use flamewm_api::{ErrorCode, FlameError, FlameResult};

use crate::backoff::next_reconnect_delay_ms;

/// How long a connection must stay ready before its drop counts as a healthy session rather than a
/// flap. Only then does the next reconnect start again from the first backoff step.
pub const STABLE_CONNECTION: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PulseState {
    #[default]
    Unavailable,
    Connecting,
    Ready,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PulseStatus {
    pub state: PulseState,
    pub revision: u64,
    pub endpoints: Vec<AudioEndpointSnapshot>,
    pub streams: Vec<AudioStreamSnapshot>,
}

impl Default for PulseStatus {
    fn default() -> Self {
        Self {
            state: PulseState::Unavailable,
            revision: 0,
            endpoints: Vec::new(),
            streams: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PulseIntent {
    SetVolume(AudioVolumeAction),
    SetMute(AudioMuteAction),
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
            initial_ms: 300,
            maximum_ms: 8_000,
            maximum_attempts: 8,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PulseController {
    generation: u64,
    server_generation: u64,
    status: PulseStatus,
    reconnect_attempts: u8,
    reconnect_pending: bool,
    slow_retry_attempts: u8,
    backoff: BackoffConfig,
    /// One list reconcile is outstanding against the server; new triggers only mark it pending.
    reconcile_in_flight: bool,
    /// A trigger arrived while a reconcile was in flight; one rerun covers the whole burst.
    reconcile_pending: bool,
    /// When the current connection became ready. Its age at the next drop decides whether the
    /// backoff restarts from the first step.
    ready_since: Option<Instant>,
}

impl PulseController {
    #[must_use]
    pub const fn generation(&self) -> u64 {
        self.generation
    }

    #[must_use]
    pub const fn server_generation(&self) -> u64 {
        self.server_generation
    }

    pub fn connect_started(&mut self) {
        self.generation = self.generation.saturating_add(1).max(1);
        self.status.revision = self.status.revision.saturating_add(1);
        self.status.state = PulseState::Connecting;
        self.reconcile_in_flight = false;
        self.reconcile_pending = false;
        self.ready_since = None;
    }

    /// Marks the connection ready. Backoff counters are left alone: a server that accepts and then
    /// drops at once must keep escalating the retry delay. See `server_restarted`.
    pub fn ready(&mut self, captured_generation: u64, now: Instant) -> bool {
        if captured_generation != self.generation {
            return false;
        }
        self.status.state = PulseState::Ready;
        self.status.revision = self.status.revision.saturating_add(1);
        self.reconnect_pending = false;
        self.ready_since.get_or_insert(now);
        true
    }

    /// The connection dropped or never came up. Backoff restarts from the first step only when the
    /// dropped connection had stayed ready for `STABLE_CONNECTION`; a shorter session is a flap and
    /// keeps the escalated delay.
    pub fn server_restarted(&mut self, now: Instant) {
        let was_stable = self
            .ready_since
            .take()
            .is_some_and(|since| now.saturating_duration_since(since) >= STABLE_CONNECTION);
        if was_stable {
            self.reconnect_attempts = 0;
            self.slow_retry_attempts = 0;
        }
        self.generation = self.generation.saturating_add(1).max(1);
        self.server_generation = self.server_generation.saturating_add(1).max(1);
        let revision = self.status.revision.saturating_add(1);
        self.status = PulseStatus::default();
        self.status.revision = revision;
        self.reconcile_in_flight = false;
        self.reconcile_pending = false;
        self.reconnect_pending = true;
    }

    pub fn reconcile(
        &mut self,
        endpoints: Vec<AudioEndpointSnapshot>,
        streams: Vec<AudioStreamSnapshot>,
        captured_generation: u64,
        captured_server_generation: u64,
    ) -> bool {
        if captured_generation != self.generation
            || captured_server_generation != self.server_generation
        {
            return false;
        }
        let revision = self.status.revision.saturating_add(1);
        self.status = PulseStatus {
            state: PulseState::Ready,
            revision,
            endpoints,
            streams,
        };
        self.reconcile_in_flight = false;
        true
    }

    /// Gate for every reconcile trigger (subscription event, ready, write acknowledgement).
    /// Returns `true` when the caller must start a list query now. While one is in flight the
    /// trigger only marks a rerun, so an event burst costs one extra reconcile, not one per event.
    pub fn request_reconcile(&mut self, captured_generation: u64) -> bool {
        if captured_generation != self.generation {
            return false;
        }
        if self.reconcile_in_flight {
            self.reconcile_pending = true;
            return false;
        }
        self.reconcile_in_flight = true;
        self.reconcile_pending = false;
        true
    }

    /// Consumes the rerun mark set by triggers that arrived during the last reconcile.
    pub fn take_pending_reconcile(&mut self, captured_generation: u64) -> bool {
        if captured_generation != self.generation {
            return false;
        }
        std::mem::take(&mut self.reconcile_pending)
    }

    /// Releases the in-flight gate when a started reconcile can no longer complete.
    pub fn reconcile_aborted(&mut self, captured_generation: u64) {
        if captured_generation == self.generation {
            self.reconcile_in_flight = false;
        }
    }

    pub fn set_volume(&self, action: AudioVolumeAction) -> FlameResult<PulseIntent> {
        self.validate_ready(action.generation, action.server_generation)?;
        if action.percent > MAX_VOLUME_PERCENT {
            return Err(FlameError::new(
                ErrorCode::InvalidArgument,
                format!("audio volume must be in 0..={MAX_VOLUME_PERCENT}"),
            ));
        }
        self.validate_target(action.target)?;
        Ok(PulseIntent::SetVolume(action))
    }

    pub fn set_mute(&self, action: AudioMuteAction) -> FlameResult<PulseIntent> {
        self.validate_ready(action.generation, action.server_generation)?;
        self.validate_target(action.target)?;
        Ok(PulseIntent::SetMute(action))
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

    /// Delay for the keep-alive retry after the fast backoff is exhausted.
    pub fn next_slow_retry_delay_ms(&mut self) -> u64 {
        crate::backoff::next_slow_retry_delay_ms(&mut self.slow_retry_attempts)
    }

    #[must_use]
    pub fn snapshot(&self) -> AudioSnapshot {
        // `is_default` is set on the default source too, so the output fields need the kind
        // check: a default input must never be reported as the output sink.
        let default_sink = self
            .status
            .endpoints
            .iter()
            .find(|endpoint| endpoint.is_default && endpoint.kind == AudioEndpointKind::Sink);
        AudioSnapshot {
            availability: if self.status.state == PulseState::Ready {
                ServiceAvailability::Available
            } else {
                ServiceAvailability::Unavailable
            },
            revision: self.status.revision,
            generation: self.generation,
            server_generation: self.server_generation,
            sink_name: default_sink.map_or_else(String::new, |sink| sink.name.clone()),
            volume_percent: default_sink.map_or(0, |sink| sink.volume_percent),
            muted: default_sink.is_some_and(|sink| sink.muted),
            ..AudioSnapshot::default()
        }
        .with_items(self.status.endpoints.clone(), self.status.streams.clone())
    }

    fn validate_ready(&self, generation: u64, server_generation: u64) -> FlameResult<()> {
        if generation != self.generation || server_generation != self.server_generation {
            return Err(FlameError::new(
                ErrorCode::StaleRevision,
                "stale PulseAudio generation",
            ));
        }
        if self.status.state != PulseState::Ready {
            return Err(FlameError::new(
                ErrorCode::Unavailable,
                "PulseAudio/PipeWire-Pulse is unavailable",
            ));
        }
        Ok(())
    }

    fn validate_target(&self, target: AudioTarget) -> FlameResult<()> {
        let found = match target {
            AudioTarget::Endpoint { id, kind } => self
                .status
                .endpoints
                .iter()
                .any(|endpoint| endpoint.id == id && endpoint.kind == kind),
            AudioTarget::Stream { id } => self.status.streams.iter().any(|stream| stream.id == id),
        };
        if found {
            Ok(())
        } else {
            Err(FlameError::new(
                ErrorCode::NotFound,
                "audio target no longer exists",
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_server_callback_is_rejected_after_restart() {
        let mut pulse = PulseController::default();
        pulse.connect_started();
        let generation = pulse.generation();
        let server_generation = pulse.server_generation();
        pulse.server_restarted(Instant::now());
        assert!(!pulse.reconcile(Vec::new(), Vec::new(), generation, server_generation));
    }

    #[test]
    fn server_restart_uses_bounded_reconnect_backoff() {
        let mut pulse = PulseController::default();
        pulse.server_restarted(Instant::now());
        assert_eq!(
            (0..=8)
                .map(|_| pulse.next_reconnect_delay_ms())
                .collect::<Vec<_>>(),
            [
                Some(300),
                Some(600),
                Some(1_200),
                Some(2_400),
                Some(4_800),
                Some(8_000),
                Some(8_000),
                Some(8_000),
                None,
            ]
        );
    }

    /// Drives `cycles` connect/ready/drop rounds, each dropping `up_for` after it became ready.
    /// Returns the reconnect delay chosen after each drop.
    fn drop_cycles(pulse: &mut PulseController, base: Instant, up_for: &[Duration]) -> Vec<u64> {
        let mut at = base;
        up_for
            .iter()
            .map(|&up| {
                pulse.connect_started();
                let generation = pulse.generation();
                assert!(pulse.ready(generation, at));
                at += up;
                pulse.server_restarted(at);
                pulse.next_reconnect_delay_ms().expect("delay while owed")
            })
            .collect()
    }

    // REGRESSION: a server that accepts then drops at once reset the counters on every ready(),
    // so every retry came back at 300 ms forever. Flaps must keep escalating.
    #[test]
    fn flapping_connection_keeps_escalating_backoff() {
        let mut pulse = PulseController::default();
        let flaps = [Duration::from_millis(20); 4];
        assert_eq!(
            drop_cycles(&mut pulse, Instant::now(), &flaps),
            [300, 600, 1_200, 2_400]
        );
    }

    #[test]
    fn stable_session_restarts_backoff_from_first_step() {
        let mut pulse = PulseController::default();
        let base = Instant::now();
        let flaps = [Duration::from_millis(20); 3];
        drop_cycles(&mut pulse, base, &flaps);
        let stable = [STABLE_CONNECTION];
        assert_eq!(
            drop_cycles(&mut pulse, base + Duration::from_secs(1), &stable),
            [300],
            "a session that held for the stable window restarts the schedule"
        );
        assert_eq!(
            drop_cycles(&mut pulse, base + Duration::from_secs(60), &flaps),
            [600, 1_200, 2_400],
            "after the reset, flaps escalate again from the second step"
        );
    }

    #[test]
    fn session_just_short_of_stable_window_keeps_backoff() {
        let mut pulse = PulseController::default();
        let base = Instant::now();
        drop_cycles(&mut pulse, base, &[Duration::from_millis(20); 2]);
        let almost = STABLE_CONNECTION
            .checked_sub(Duration::from_millis(1))
            .unwrap();
        assert_eq!(drop_cycles(&mut pulse, base, &[almost]), [1_200]);
    }

    #[test]
    fn stable_session_resets_the_slow_retry_too() {
        let mut pulse = PulseController::default();
        let base = Instant::now();
        drop_cycles(&mut pulse, base, &[Duration::from_millis(20); 8]);
        assert_eq!(
            pulse.next_reconnect_delay_ms(),
            None,
            "fast schedule exhausted"
        );
        assert_eq!(pulse.next_slow_retry_delay_ms(), 5_000);
        assert_eq!(pulse.next_slow_retry_delay_ms(), 10_000);
        drop_cycles(
            &mut pulse,
            base + Duration::from_secs(1),
            &[STABLE_CONNECTION],
        );
        assert_eq!(pulse.next_slow_retry_delay_ms(), 5_000);
    }

    #[test]
    fn failed_connect_without_ready_does_not_reset() {
        let mut pulse = PulseController::default();
        let base = Instant::now();
        drop_cycles(&mut pulse, base, &[Duration::from_millis(20); 2]);
        pulse.connect_started();
        pulse.server_restarted(base + STABLE_CONNECTION * 3);
        assert_eq!(pulse.next_reconnect_delay_ms(), Some(1_200));
    }

    #[test]
    fn refused_stale_ready_does_not_start_the_stable_timer() {
        let mut pulse = PulseController::default();
        let base = Instant::now();
        drop_cycles(&mut pulse, base, &[Duration::from_millis(20); 2]);
        pulse.connect_started();
        let stale = pulse.generation();
        pulse.connect_started();
        assert!(!pulse.ready(stale, base));
        pulse.server_restarted(base + STABLE_CONNECTION * 2);
        assert_eq!(
            pulse.next_reconnect_delay_ms(),
            Some(1_200),
            "a refused ready leaves no stable session behind"
        );
    }

    // REGRESSION: a burst of sink events used to start one full reconcile per event because the
    // intent was taken right after the pending mark. A burst during flight must cost one rerun.
    #[test]
    fn subscription_burst_coalesces_into_one_rerun() {
        let mut pulse = PulseController::default();
        pulse.connect_started();
        let generation = pulse.generation();
        let server_generation = pulse.server_generation();
        assert!(
            pulse.request_reconcile(generation),
            "first event starts a query"
        );
        assert!(
            !pulse.request_reconcile(generation),
            "event during flight is coalesced"
        );
        assert!(!pulse.request_reconcile(generation));
        assert!(pulse.reconcile(Vec::new(), Vec::new(), generation, server_generation));
        assert!(
            pulse.take_pending_reconcile(generation),
            "burst leaves one rerun"
        );
        assert!(
            !pulse.take_pending_reconcile(generation),
            "rerun is consumed once"
        );
        assert!(
            pulse.request_reconcile(generation),
            "rerun starts a fresh query"
        );
    }

    // REGRESSION: a reconcile whose callbacks never complete must not wedge the gate forever.
    #[test]
    fn aborted_reconcile_releases_the_gate() {
        let mut pulse = PulseController::default();
        pulse.connect_started();
        let generation = pulse.generation();
        assert!(pulse.request_reconcile(generation));
        assert!(!pulse.request_reconcile(generation));
        pulse.reconcile_aborted(generation);
        assert!(pulse.request_reconcile(generation));
    }

    #[test]
    fn new_connection_drops_an_in_flight_reconcile() {
        let mut pulse = PulseController::default();
        pulse.connect_started();
        let old_generation = pulse.generation();
        assert!(pulse.request_reconcile(old_generation));
        pulse.connect_started();
        assert!(
            !pulse.take_pending_reconcile(old_generation),
            "stale generation"
        );
        assert!(pulse.request_reconcile(pulse.generation()));
    }

    fn endpoint(
        kind: AudioEndpointKind,
        id: u32,
        volume_percent: u8,
        muted: bool,
        is_default: bool,
    ) -> AudioEndpointSnapshot {
        AudioEndpointSnapshot {
            id,
            kind,
            name: format!("device{id}"),
            description: String::new(),
            volume_percent,
            muted,
            is_default,
        }
    }

    fn snapshot_with(endpoints: Vec<AudioEndpointSnapshot>) -> AudioSnapshot {
        let mut pulse = PulseController::default();
        pulse.connect_started();
        let generation = pulse.generation();
        assert!(pulse.ready(generation, Instant::now()));
        assert!(pulse.reconcile(endpoints, Vec::new(), generation, pulse.server_generation()));
        pulse.snapshot()
    }

    #[test]
    fn default_source_without_default_sink_leaves_output_fields_empty() {
        let snapshot = snapshot_with(vec![
            endpoint(AudioEndpointKind::Source, 1, 30, true, true),
            endpoint(AudioEndpointKind::Sink, 2, 80, true, false),
        ]);
        assert_eq!(snapshot.sink_name, "");
        assert_eq!(snapshot.volume_percent, 0);
        assert!(!snapshot.muted);
        let source = snapshot
            .endpoints()
            .iter()
            .find(|endpoint| endpoint.kind == AudioEndpointKind::Source)
            .expect("default source stays listed as input");
        assert!(source.is_default);
    }

    #[test]
    fn default_source_listed_first_does_not_shadow_default_sink() {
        let snapshot = snapshot_with(vec![
            endpoint(AudioEndpointKind::Source, 1, 30, true, true),
            endpoint(AudioEndpointKind::Sink, 2, 70, false, true),
        ]);
        assert_eq!(snapshot.sink_name, "device2");
        assert_eq!(snapshot.volume_percent, 70);
        assert!(!snapshot.muted);
    }

    #[test]
    fn target_actions_reject_stale_server_and_unknown_id() {
        let mut pulse = PulseController::default();
        pulse.connect_started();
        let generation = pulse.generation();
        assert!(pulse.ready(generation, Instant::now()));
        assert!(pulse.reconcile(
            vec![AudioEndpointSnapshot {
                id: 4,
                kind: flamewm_api::system::AudioEndpointKind::Sink,
                name: "sink".to_owned(),
                description: String::new(),
                volume_percent: 100,
                muted: false,
                is_default: true,
            }],
            Vec::new(),
            generation,
            pulse.server_generation(),
        ));
        let stale = pulse.set_volume(AudioVolumeAction {
            target: AudioTarget::Endpoint {
                id: 4,
                kind: flamewm_api::system::AudioEndpointKind::Sink,
            },
            percent: 100,
            generation,
            server_generation: 1,
        });
        assert_eq!(
            stale.expect_err("stale server").code,
            ErrorCode::StaleRevision
        );
        let missing = pulse.set_mute(AudioMuteAction {
            target: AudioTarget::Stream { id: 9 },
            muted: true,
            generation,
            server_generation: pulse.server_generation(),
        });
        assert_eq!(
            missing.expect_err("missing stream").code,
            ErrorCode::NotFound
        );
    }
}
