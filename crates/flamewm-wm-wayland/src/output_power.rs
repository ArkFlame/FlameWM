//! Output power (DPMS) state for the DRM backend.
//!
//! Pure logic: no smithay or DRM handles, so every rule here runs in host tests.
//!
//! * `target` is what the output should be, `applied` is what the hardware last confirmed.
//!   Both are kept per output by [`PowerRegistry`], which is the single authority for power.
//! * [`PowerRegistry::request`] and [`PowerRegistry::idle_timeout`] return [`Apply`] records. The
//!   backend turns each one into one atomic commit and reports the outcome through
//!   [`PowerRegistry::finish_apply`]. At most one commit per output is in flight.
//! * Power-off is not disconnect. Only [`PowerRegistry::disconnect`] forgets an output.
//! * Frames are suppressed while `target` or `applied` is Off ([`PowerRegistry::frame_allowed`]).
//! * A wake sets a full-damage flag ([`PowerRegistry::take_full_damage`]) because scanout contents
//!   are stale after a blank.
//! * The wlr-output-power-management global is advertised only when some output has a working
//!   mechanism ([`PowerRegistry::advertise_protocol`]).

use std::collections::BTreeMap;

/// Power mode of one output. Matches `zwlr_output_power_v1::mode` (off = 0, on = 1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerMode {
    Off,
    On,
}

impl PowerMode {
    /// Wire value of `zwlr_output_power_v1::mode`.
    #[must_use]
    pub fn wire(self) -> u32 {
        match self {
            PowerMode::Off => 0,
            PowerMode::On => 1,
        }
    }

    /// Value of the DRM connector `DPMS` property (`DRM_MODE_DPMS_ON` = 0, `DRM_MODE_DPMS_OFF` = 3).
    #[must_use]
    pub fn dpms_value(self) -> u64 {
        match self {
            PowerMode::Off => 3,
            PowerMode::On => 0,
        }
    }

    /// Value of the CRTC `ACTIVE` property.
    #[must_use]
    pub fn active_value(self) -> u64 {
        match self {
            PowerMode::Off => 0,
            PowerMode::On => 1,
        }
    }
}

/// Why an output is off. Idle-off is undone by input; client-off is undone only by the client.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OffReason {
    Client,
    Idle,
}

/// Hardware mechanism that can change power for one output, probed at connector setup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Capability {
    /// No writable power mechanism. The output is not controllable and is not advertised.
    None,
    /// Connector `DPMS` property (preferred: keeps the CRTC and mode set intact).
    ConnectorDpms,
    /// CRTC `ACTIVE` property. Wake requires a modeset.
    CrtcActive,
}

/// DRM property written for a power change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerProperty {
    ConnectorDpms,
    CrtcActive,
}

/// One property write for an atomic commit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HwWrite {
    pub property: PowerProperty,
    pub value: u64,
    /// True when the commit must include a modeset (CRTC `ACTIVE` wake).
    pub modeset: bool,
}

/// A power change the backend must commit for one output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Apply {
    pub output: String,
    pub mode: PowerMode,
    pub write: HwWrite,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerError {
    UnknownOutput,
    Unsupported,
}

/// Hardware write needed to move an output with `capability` to `mode`. `None` when unsupported.
#[must_use]
pub fn hw_write(capability: Capability, mode: PowerMode) -> Option<HwWrite> {
    match capability {
        Capability::None => None,
        Capability::ConnectorDpms => Some(HwWrite {
            property: PowerProperty::ConnectorDpms,
            value: mode.dpms_value(),
            modeset: false,
        }),
        Capability::CrtcActive => Some(HwWrite {
            property: PowerProperty::CrtcActive,
            value: mode.active_value(),
            modeset: mode == PowerMode::On,
        }),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct OutputPower {
    capability: Capability,
    applied: PowerMode,
    target: PowerMode,
    off_reason: Option<OffReason>,
    /// `off_reason` as it was when the in-flight commit was issued.
    commit_reason: Option<OffReason>,
    /// Reason the hardware is off for, as last confirmed. A failed commit restores it, so an
    /// idle-off output stays idle-off and input can retry the wake.
    applied_reason: Option<OffReason>,
    in_flight: bool,
    full_damage: bool,
    /// The in-flight commit is the catch-up after a device rebuild; a failure must not re-light a
    /// client-off output (the target stays, the retry waits for the next request).
    catch_up: bool,
}

impl OutputPower {
    fn new(capability: Capability) -> Self {
        Self {
            capability,
            applied: PowerMode::On,
            target: PowerMode::On,
            off_reason: None,
            commit_reason: None,
            applied_reason: None,
            in_flight: false,
            full_damage: false,
            catch_up: false,
        }
    }
}

/// Starts the next commit for `state` if its target differs from what is applied and nothing is in
/// flight. Marks the commit in flight.
fn next_apply(output: &str, state: &mut OutputPower) -> Option<Apply> {
    if state.in_flight || state.target == state.applied {
        return None;
    }
    let write = hw_write(state.capability, state.target)?;
    state.in_flight = true;
    state.commit_reason = state.off_reason;
    Some(Apply {
        output: output.to_owned(),
        mode: state.target,
        write,
    })
}

/// Authoritative per-output power state.
#[derive(Debug, Default)]
pub struct PowerRegistry {
    outputs: BTreeMap<String, OutputPower>,
    /// Some idle inhibitor is alive. A level set from the compositor's pruned inhibitor set.
    inhibited: bool,
    /// An idle timeout has turned at least one output off since the last time
    /// `input_activity` found none left to wake. Gates the per-event scan.
    idle_ever_fired: bool,
    pending: Vec<Apply>,
}

impl PowerRegistry {
    /// Queues commits for the backend to pick up with [`take_pending`](Self::take_pending).
    pub fn enqueue(&mut self, applies: impl IntoIterator<Item = Apply>) {
        self.pending.extend(applies);
    }

    /// True while queued commits wait for the backend. The DRM scheduler checks this so a wake
    /// queued while every output is gated still reaches `commit_power`.
    #[must_use]
    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Drains the commits queued since the last call, in the order they were issued.
    pub fn take_pending(&mut self) -> Vec<Apply> {
        std::mem::take(&mut self.pending)
    }

    /// Adds an output on connect. An existing entry keeps its power state (so a re-register
    /// never wakes an output that a client turned off) but refreshes its capability. A probe that
    /// finds no mechanism does not replace a known one: a transient property read error during a
    /// device rebuild would otherwise leave an off output that no request can wake.
    pub fn register(&mut self, output: &str, capability: Capability) {
        match self.outputs.entry(output.to_owned()) {
            std::collections::btree_map::Entry::Occupied(mut entry) => {
                if capability != Capability::None {
                    entry.get_mut().capability = capability;
                }
            }
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(OutputPower::new(capability));
            }
        }
    }

    /// Forgets an output on real disconnect. This is the only path that drops power state.
    pub fn disconnect(&mut self, output: &str) {
        self.outputs.remove(output);
        // Queued writes name the connector, not the surface: a re-plug under the same name would
        // otherwise receive a write aimed at the output that went away.
        self.pending.retain(|apply| apply.output != output);
    }

    /// The hardware came back lit from a fresh modeset (device rebuild). The desired power and its
    /// reason are kept; the applied state becomes On, writes queued for the old surface are dropped,
    /// and the commit that brings the hardware to the target, if any, is returned.
    pub fn hardware_reset(&mut self, output: &str) -> Option<Apply> {
        self.pending.retain(|apply| apply.output != output);
        let state = self.outputs.get_mut(output)?;
        state.in_flight = false;
        state.applied = PowerMode::On;
        state.applied_reason = None;
        let apply = next_apply(output, state);
        state.catch_up = apply.is_some();
        apply
    }

    /// Power the hardware last confirmed.
    #[must_use]
    pub fn applied_mode(&self, output: &str) -> Option<PowerMode> {
        self.outputs.get(output).map(|s| s.applied)
    }

    /// Power the output is being driven towards.
    #[must_use]
    pub fn target_mode(&self, output: &str) -> Option<PowerMode> {
        self.outputs.get(output).map(|s| s.target)
    }

    /// Advertise `zwlr_output_power_manager_v1` only when some output can really change power.
    #[must_use]
    pub fn advertise_protocol(&self) -> bool {
        self.outputs
            .values()
            .any(|s| s.capability != Capability::None)
    }

    /// Client or config request for an output. Returns the commit to issue now, if any.
    pub fn request(
        &mut self,
        output: &str,
        mode: PowerMode,
        reason: OffReason,
    ) -> Result<Option<Apply>, PowerError> {
        if mode == PowerMode::Off && reason == OffReason::Idle {
            // Any idle-off output must be wakeable by input, whichever path requested it;
            // `input_activity` clears this again once nothing is idle-off.
            self.idle_ever_fired = true;
        }
        let state = self
            .outputs
            .get_mut(output)
            .ok_or(PowerError::UnknownOutput)?;
        if state.capability == Capability::None {
            return Err(PowerError::Unsupported);
        }
        state.target = mode;
        state.off_reason = match mode {
            PowerMode::Off => Some(reason),
            PowerMode::On => None,
        };
        Ok(next_apply(output, state))
    }

    /// Reports the outcome of a commit issued by [`request`](Self::request),
    /// [`idle_timeout`](Self::idle_timeout) or [`input_activity`](Self::input_activity).
    ///
    /// On failure the target reverts to the applied mode, so frames keep matching the real output.
    /// The caller then fails the protocol request. Returns the next commit if the target moved
    /// while this one was in flight.
    pub fn finish_apply(
        &mut self,
        output: &str,
        mode: PowerMode,
        ok: bool,
    ) -> Result<Option<Apply>, PowerError> {
        let state = self
            .outputs
            .get_mut(output)
            .ok_or(PowerError::UnknownOutput)?;
        state.in_flight = false;
        if std::mem::take(&mut state.catch_up) && !ok {
            // Keep the client's desired state; no retry here (it would spin inside the commit loop).
            return Ok(None);
        }
        if ok {
            if mode == PowerMode::On && state.applied == PowerMode::Off {
                state.full_damage = true;
            }
            state.applied = mode;
            state.applied_reason = match mode {
                PowerMode::Off => state.commit_reason,
                PowerMode::On => None,
            };
        } else {
            // Restore the confirmed state. Idle wake requests remain retryable on the next
            // activity event; client requests still fail without silently retrying.
            state.target = state.applied;
            state.off_reason = state.applied_reason;
        }
        Ok(next_apply(output, state))
    }

    /// True when the render loop may schedule a frame for this output. False while the output is
    /// off or being turned off, and for outputs that were never registered.
    #[must_use]
    pub fn frame_allowed(&self, output: &str) -> bool {
        self.outputs
            .get(output)
            .is_some_and(|s| s.applied == PowerMode::On && s.target == PowerMode::On)
    }

    /// Returns true once after a wake, so the backend damages the whole output before the next frame.
    pub fn take_full_damage(&mut self, output: &str) -> bool {
        match self.outputs.get_mut(output) {
            Some(state) => std::mem::take(&mut state.full_damage),
            None => false,
        }
    }

    /// Records whether any idle inhibitor is alive right now. Does not wake outputs. A level, not a
    /// count: the compositor's inhibitor set prunes dead surfaces, so counted add/remove would drift.
    pub fn set_idle_inhibited(&mut self, inhibited: bool) {
        self.inhibited = inhibited;
    }

    #[must_use]
    pub fn idle_inhibited(&self) -> bool {
        self.inhibited
    }

    /// True when the idle timer has work: some controllable output is still meant to be on. When
    /// false, arming the idle clock only produces a timer that fires and does nothing.
    #[must_use]
    pub fn has_idle_candidates(&self) -> bool {
        self.outputs
            .values()
            .any(|s| s.capability != Capability::None && s.target == PowerMode::On)
    }

    /// Idle timer fired. Turns off every on output, unless an inhibitor is active. Outputs already
    /// off keep their reason, so a client-off is never re-labelled as idle.
    pub fn idle_timeout(&mut self) -> Vec<Apply> {
        // Same filter as the collection below: with no controllable on output there is nothing to turn off.
        if self.idle_inhibited() || !self.has_idle_candidates() {
            return Vec::new();
        }
        let names: Vec<String> = self
            .outputs
            .iter()
            .filter(|(_, s)| s.capability != Capability::None && s.target == PowerMode::On)
            .map(|(name, _)| name.clone())
            .collect();
        self.idle_ever_fired = true;
        self.request_all(&names, PowerMode::Off, OffReason::Idle)
    }

    /// Input arrived. Wakes outputs that went off because of idle. Client-off outputs stay off.
    pub fn input_activity(&mut self) -> Vec<Apply> {
        // Runs on every input event: avoid scanning outputs unless an idle timer could have
        // turned one off. Wake retries remain handled by the predicate below.
        if !self.idle_ever_fired {
            return Vec::new();
        }
        if !self.wakes_on_input() {
            self.idle_ever_fired = false;
            return Vec::new();
        }
        let names: Vec<String> = self
            .outputs
            .iter()
            .filter(|(_, s)| s.target == PowerMode::Off && s.off_reason == Some(OffReason::Idle))
            .map(|(name, _)| name.clone())
            .collect();
        // Keep the flag set after issuing: if the wake apply fails, `finish_apply` restores the
        // idle-off state and the next input must retry it. The next input clears the flag when
        // no idle-off output remains.
        self.request_all(&names, PowerMode::On, OffReason::Client)
    }

    /// True when input would wake at least one output: some output is off because of idle. Same
    /// filter as [`input_activity`](Self::input_activity), read-only, so it can be sampled before the wake.
    #[must_use]
    pub fn wakes_on_input(&self) -> bool {
        self.outputs
            .values()
            .any(|s| s.target == PowerMode::Off && s.off_reason == Some(OffReason::Idle))
    }

    fn request_all(&mut self, names: &[String], mode: PowerMode, reason: OffReason) -> Vec<Apply> {
        let mut issued = Vec::new();
        for name in names {
            if let Ok(Some(apply)) = self.request(name, mode, reason) {
                issued.push(apply);
            }
        }
        issued
    }
}

use std::time::Duration;

/// Idle display-off delay for `idleDisplayOffMinutes`. Zero means the feature is off.
#[must_use]
pub fn idle_off_after(minutes: u16) -> Option<Duration> {
    (minutes > 0).then(|| Duration::from_secs(u64::from(minutes) * 60))
}

/// One step of the idle timer, given how long since the last input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdleStep {
    /// Input is recent: fire again when the idle period would end.
    Wait(Duration),
    /// An inhibitor is alive: check again after a full period.
    Recheck(Duration),
    /// Idle period elapsed with no inhibitor: turn idle outputs off.
    Off,
}

#[must_use]
pub fn idle_step(idle_for: Duration, after: Duration, inhibited: bool) -> IdleStep {
    if idle_for < after {
        IdleStep::Wait(after.saturating_sub(idle_for))
    } else if inhibited {
        IdleStep::Recheck(after)
    } else {
        IdleStep::Off
    }
}

/// Time left until the idle-off deadline, measured from the last input. Zero when already due, so a
/// release that arrives after the deadline turns outputs off at once.
#[must_use]
pub fn release_delay(idle_for: Duration, after: Duration) -> Duration {
    after.saturating_sub(idle_for)
}

/// Idle auto-lock delay for `lockTimeoutMinutes`. Zero means manual lock only.
#[must_use]
pub fn idle_lock_after(minutes: u16) -> Option<Duration> {
    idle_off_after(minutes)
}

/// True when the idle auto-lock is due: enabled, not yet latched for this idle episode, and the idle
/// time has reached the threshold. The latch is cleared by input, so one idle episode locks once.
#[must_use]
pub fn lock_due(idle_for: Duration, after: Option<Duration>, latched: bool) -> bool {
    !latched && after.is_some_and(|after| idle_for >= after)
}

/// Delay from the last input until the nearest pending idle action (display-off or auto-lock).
/// `None` means nothing is pending, so no timer is armed and an idle session wakes the loop zero
/// times. Each action passes `None` when it is off, inhibited or already done.
#[must_use]
pub fn next_idle_delay(
    idle_for: Duration,
    off_after: Option<Duration>,
    lock_after: Option<Duration>,
) -> Option<Duration> {
    [off_after, lock_after]
        .into_iter()
        .flatten()
        .map(|after| release_delay(idle_for, after))
        .min()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn registry(outputs: &[(&str, Capability)]) -> PowerRegistry {
        let mut reg = PowerRegistry::default();
        for (name, cap) in outputs {
            reg.register(name, *cap);
        }
        reg
    }

    #[test]
    fn registered_output_starts_on_and_frames_are_allowed() {
        let reg = registry(&[("DP-1", Capability::ConnectorDpms)]);
        assert_eq!(reg.applied_mode("DP-1"), Some(PowerMode::On));
        assert!(reg.frame_allowed("DP-1"));
        assert!(
            !reg.frame_allowed("HDMI-A-1"),
            "unregistered output must not schedule frames"
        );
    }

    #[test]
    fn off_request_issues_dpms_write_and_suppresses_frames_at_once() {
        let mut reg = registry(&[("DP-1", Capability::ConnectorDpms)]);
        let apply = reg
            .request("DP-1", PowerMode::Off, OffReason::Client)
            .unwrap()
            .expect("off must issue a commit");
        assert_eq!(apply.output, "DP-1");
        assert_eq!(apply.mode, PowerMode::Off);
        assert_eq!(
            apply.write,
            HwWrite {
                property: PowerProperty::ConnectorDpms,
                value: 3,
                modeset: false
            }
        );
        assert!(
            !reg.frame_allowed("DP-1"),
            "frames stop before the commit lands"
        );
        assert_eq!(
            reg.applied_mode("DP-1"),
            Some(PowerMode::On),
            "applied only moves on success"
        );
    }

    #[test]
    fn confirmed_off_stays_suppressed_and_sets_no_full_damage() {
        let mut reg = registry(&[("DP-1", Capability::ConnectorDpms)]);
        reg.request("DP-1", PowerMode::Off, OffReason::Client)
            .unwrap();
        assert_eq!(reg.finish_apply("DP-1", PowerMode::Off, true), Ok(None));
        assert_eq!(reg.applied_mode("DP-1"), Some(PowerMode::Off));
        assert!(!reg.frame_allowed("DP-1"));
        assert!(
            !reg.take_full_damage("DP-1"),
            "going off does not need a repaint"
        );
    }

    #[test]
    fn crtc_wake_requires_modeset_and_full_damage_exactly_once() {
        let mut reg = registry(&[("DP-1", Capability::CrtcActive)]);
        reg.request("DP-1", PowerMode::Off, OffReason::Client)
            .unwrap();
        reg.finish_apply("DP-1", PowerMode::Off, true).unwrap();

        let apply = reg
            .request("DP-1", PowerMode::On, OffReason::Client)
            .unwrap()
            .expect("wake must issue a commit");
        assert_eq!(
            apply.write,
            HwWrite {
                property: PowerProperty::CrtcActive,
                value: 1,
                modeset: true
            }
        );
        assert!(
            !reg.frame_allowed("DP-1"),
            "no frame until the wake commit lands"
        );

        assert_eq!(reg.finish_apply("DP-1", PowerMode::On, true), Ok(None));
        assert!(reg.frame_allowed("DP-1"));
        assert!(reg.take_full_damage("DP-1"));
        assert!(!reg.take_full_damage("DP-1"), "flag is consumed");
    }

    #[test]
    fn connector_dpms_wake_needs_full_damage_but_no_modeset() {
        let mut reg = registry(&[("DP-1", Capability::ConnectorDpms)]);
        reg.request("DP-1", PowerMode::Off, OffReason::Client)
            .unwrap();
        reg.finish_apply("DP-1", PowerMode::Off, true).unwrap();
        let apply = reg
            .request("DP-1", PowerMode::On, OffReason::Client)
            .unwrap()
            .unwrap();
        assert!(!apply.write.modeset);
        assert_eq!(apply.write.value, 0);
        reg.finish_apply("DP-1", PowerMode::On, true).unwrap();
        assert!(reg.take_full_damage("DP-1"));
    }

    #[test]
    fn failed_off_reverts_target_and_keeps_frames_running() {
        let mut reg = registry(&[("DP-1", Capability::ConnectorDpms)]);
        reg.request("DP-1", PowerMode::Off, OffReason::Client)
            .unwrap();
        assert_eq!(reg.finish_apply("DP-1", PowerMode::Off, false), Ok(None));
        assert_eq!(reg.target_mode("DP-1"), Some(PowerMode::On));
        assert_eq!(reg.applied_mode("DP-1"), Some(PowerMode::On));
        assert!(reg.frame_allowed("DP-1"));
    }

    #[test]
    fn requests_during_flight_coalesce_and_chain_after_completion() {
        let mut reg = registry(&[("DP-1", Capability::ConnectorDpms)]);
        assert!(
            reg.request("DP-1", PowerMode::Off, OffReason::Client)
                .unwrap()
                .is_some()
        );
        assert_eq!(
            reg.request("DP-1", PowerMode::On, OffReason::Client),
            Ok(None),
            "one commit in flight per output"
        );
        let next = reg
            .finish_apply("DP-1", PowerMode::Off, true)
            .unwrap()
            .expect("target moved, so a follow-up commit is due");
        assert_eq!(next.mode, PowerMode::On);
        assert_eq!(reg.finish_apply("DP-1", PowerMode::On, true), Ok(None));
        assert!(reg.frame_allowed("DP-1"));
        assert!(reg.take_full_damage("DP-1"));
    }

    #[test]
    fn unsupported_output_refuses_and_is_not_advertised() {
        let mut reg = registry(&[("DP-1", Capability::None)]);
        assert!(!reg.advertise_protocol());
        assert_eq!(
            reg.request("DP-1", PowerMode::Off, OffReason::Client),
            Err(PowerError::Unsupported)
        );
        assert_eq!(reg.applied_mode("DP-1"), Some(PowerMode::On));
    }

    #[test]
    fn protocol_advertised_when_any_output_is_controllable() {
        let mut reg = PowerRegistry::default();
        assert!(!reg.advertise_protocol(), "no outputs, no global");
        reg.register("DP-1", Capability::None);
        assert!(!reg.advertise_protocol());
        reg.register("HDMI-A-1", Capability::CrtcActive);
        assert!(reg.advertise_protocol());
    }

    #[test]
    fn unknown_output_is_an_error_not_a_panic() {
        let mut reg = PowerRegistry::default();
        assert_eq!(
            reg.request("nope", PowerMode::Off, OffReason::Client),
            Err(PowerError::UnknownOutput)
        );
        assert_eq!(
            reg.finish_apply("nope", PowerMode::Off, true),
            Err(PowerError::UnknownOutput)
        );
        assert!(!reg.take_full_damage("nope"));
    }

    #[test]
    fn idle_timeout_is_blocked_by_inhibitor_until_released() {
        let mut reg = registry(&[("DP-1", Capability::ConnectorDpms)]);
        reg.set_idle_inhibited(true);
        assert_eq!(reg.idle_timeout().len(), 0);
        assert_eq!(reg.applied_mode("DP-1"), Some(PowerMode::On));
        reg.set_idle_inhibited(false);
        assert_eq!(reg.idle_timeout().len(), 1);
    }

    #[test]
    fn inhibitor_appearing_does_not_wake_idle_off_output() {
        let mut reg = registry(&[("DP-1", Capability::ConnectorDpms)]);
        reg.idle_timeout();
        reg.finish_apply("DP-1", PowerMode::Off, true).unwrap();
        reg.set_idle_inhibited(true);
        assert_eq!(reg.target_mode("DP-1"), Some(PowerMode::Off));
    }

    #[test]
    fn input_wakes_idle_off_but_never_client_off() {
        let mut reg = registry(&[
            ("DP-1", Capability::ConnectorDpms),
            ("HDMI-A-1", Capability::ConnectorDpms),
        ]);
        reg.request("DP-1", PowerMode::Off, OffReason::Client)
            .unwrap();
        reg.finish_apply("DP-1", PowerMode::Off, true).unwrap();

        let idle = reg.idle_timeout();
        assert_eq!(idle.len(), 1, "client-off DP-1 is not touched by idle");
        assert_eq!(idle[0].output, "HDMI-A-1");
        reg.finish_apply("HDMI-A-1", PowerMode::Off, true).unwrap();

        let woke = reg.input_activity();
        assert_eq!(woke.len(), 1);
        assert_eq!(woke[0].output, "HDMI-A-1");
        assert_eq!(woke[0].mode, PowerMode::On);
        assert_eq!(
            reg.target_mode("DP-1"),
            Some(PowerMode::Off),
            "client-off survives input"
        );
    }

    #[test]
    fn idle_timeout_skips_unsupported_and_already_off_outputs() {
        let mut reg = registry(&[
            ("DP-1", Capability::None),
            ("HDMI-A-1", Capability::ConnectorDpms),
        ]);
        assert_eq!(reg.idle_timeout().len(), 1);
        assert!(
            reg.idle_timeout().is_empty(),
            "already off, nothing to issue"
        );
    }

    #[test]
    fn disconnect_forgets_state_and_reconnect_starts_on() {
        let mut reg = registry(&[("DP-1", Capability::ConnectorDpms)]);
        reg.request("DP-1", PowerMode::Off, OffReason::Client)
            .unwrap();
        reg.finish_apply("DP-1", PowerMode::Off, true).unwrap();
        reg.disconnect("DP-1");
        assert_eq!(reg.applied_mode("DP-1"), None);
        reg.register("DP-1", Capability::ConnectorDpms);
        assert_eq!(reg.applied_mode("DP-1"), Some(PowerMode::On));
    }

    #[test]
    fn re_register_keeps_power_state() {
        let mut reg = registry(&[("DP-1", Capability::ConnectorDpms)]);
        reg.request("DP-1", PowerMode::Off, OffReason::Client)
            .unwrap();
        reg.finish_apply("DP-1", PowerMode::Off, true).unwrap();
        reg.register("DP-1", Capability::ConnectorDpms);
        assert_eq!(reg.applied_mode("DP-1"), Some(PowerMode::Off));
    }

    #[test]
    fn failed_probe_on_rebuild_keeps_the_wake_path() {
        let mut reg = registry(&[("DP-1", Capability::ConnectorDpms)]);
        reg.request("DP-1", PowerMode::Off, OffReason::Idle)
            .unwrap();
        reg.finish_apply("DP-1", PowerMode::Off, true).unwrap();
        // A property read error on rebuild probes as no mechanism; the known one must survive it.
        reg.register("DP-1", Capability::None);
        assert_eq!(
            reg.input_activity().len(),
            1,
            "idle-off output stays wakeable"
        );
    }

    #[test]
    fn failed_wake_of_idle_off_output_stays_idle_and_input_retries() {
        let mut reg = registry(&[("DP-1", Capability::CrtcActive)]);
        reg.request("DP-1", PowerMode::Off, OffReason::Idle)
            .unwrap();
        reg.finish_apply("DP-1", PowerMode::Off, true).unwrap();
        // Input wake fails (EBUSY, pause): the output must stay idle-off, not turn client-off.
        assert_eq!(reg.input_activity().len(), 1);
        assert_eq!(reg.finish_apply("DP-1", PowerMode::On, false), Ok(None));
        assert_eq!(reg.target_mode("DP-1"), Some(PowerMode::Off));
        assert_eq!(reg.input_activity().len(), 1, "next input retries the wake");
    }

    #[test]
    fn failed_client_wake_of_idle_off_output_stays_retryable_by_input() {
        let mut reg = registry(&[("DP-1", Capability::CrtcActive)]);
        reg.request("DP-1", PowerMode::Off, OffReason::Idle)
            .unwrap();
        reg.finish_apply("DP-1", PowerMode::Off, true).unwrap();
        reg.request("DP-1", PowerMode::On, OffReason::Client)
            .unwrap();
        reg.finish_apply("DP-1", PowerMode::On, false).unwrap();
        assert_eq!(reg.target_mode("DP-1"), Some(PowerMode::Off));
        assert_eq!(reg.input_activity().len(), 1);
    }

    #[test]
    fn failed_wake_of_client_off_output_stays_client_off() {
        let mut reg = registry(&[("DP-1", Capability::CrtcActive)]);
        reg.request("DP-1", PowerMode::Off, OffReason::Client)
            .unwrap();
        reg.finish_apply("DP-1", PowerMode::Off, true).unwrap();
        reg.request("DP-1", PowerMode::On, OffReason::Client)
            .unwrap();
        reg.finish_apply("DP-1", PowerMode::On, false).unwrap();
        assert_eq!(reg.target_mode("DP-1"), Some(PowerMode::Off));
        assert!(
            reg.input_activity().is_empty(),
            "client-off is never input-woken"
        );
    }

    #[test]
    fn idle_off_is_not_relabelled_by_a_failed_off_retry() {
        let mut reg = registry(&[("DP-1", Capability::ConnectorDpms)]);
        reg.request("DP-1", PowerMode::Off, OffReason::Idle)
            .unwrap();
        // The off commit fails: hardware stays on, nothing idle-off was confirmed.
        reg.finish_apply("DP-1", PowerMode::Off, false).unwrap();
        assert_eq!(reg.target_mode("DP-1"), Some(PowerMode::On));
        assert_eq!(reg.input_activity().len(), 0);
    }

    #[test]
    fn idle_step_waits_then_turns_off_unless_inhibited() {
        let after = Duration::from_secs(60);
        assert_eq!(
            idle_step(Duration::from_secs(10), after, false),
            IdleStep::Wait(Duration::from_secs(50))
        );
        assert_eq!(idle_step(after, after, false), IdleStep::Off);
        assert_eq!(idle_step(after, after, true), IdleStep::Recheck(after));
    }

    #[test]
    fn next_idle_delay_is_the_nearest_pending_action_or_none() {
        let off = Some(Duration::from_secs(60));
        let lock = Some(Duration::from_secs(600));
        let idle = Duration::from_secs(10);
        assert_eq!(next_idle_delay(idle, None, None), None, "nothing pending");
        assert_eq!(
            next_idle_delay(idle, off, lock),
            Some(Duration::from_secs(50)),
            "display-off comes first"
        );
        assert_eq!(
            next_idle_delay(idle, None, lock),
            Some(Duration::from_secs(590)),
            "auto-lock alone, display-off inhibited or off"
        );
        assert_eq!(
            next_idle_delay(Duration::from_secs(700), off, lock),
            Some(Duration::ZERO),
            "an overdue action is due at once"
        );
    }

    #[test]
    fn lock_is_due_once_per_idle_episode_past_the_threshold() {
        let after = Some(Duration::from_secs(300));
        assert!(!lock_due(Duration::from_secs(299), after, false));
        assert!(lock_due(Duration::from_secs(300), after, false));
        assert!(!lock_due(Duration::from_secs(900), after, true), "latched");
        assert!(
            !lock_due(Duration::from_secs(900), None, false),
            "manual only"
        );
    }

    #[test]
    fn idle_lock_after_is_off_for_zero_minutes() {
        assert_eq!(idle_lock_after(0), None);
        assert_eq!(idle_lock_after(5), Some(Duration::from_secs(300)));
    }

    #[test]
    fn idle_candidates_exclude_off_and_unsupported_outputs() {
        let mut reg = PowerRegistry::default();
        assert!(!reg.has_idle_candidates(), "no outputs");
        reg.register("DP-1", Capability::None);
        assert!(!reg.has_idle_candidates(), "unsupported is not a candidate");
        reg.register("HDMI-A-1", Capability::ConnectorDpms);
        assert!(reg.has_idle_candidates());
        reg.idle_timeout();
        reg.finish_apply("HDMI-A-1", PowerMode::Off, true).unwrap();
        assert!(!reg.has_idle_candidates(), "already off");
    }

    #[test]
    fn idle_off_after_is_off_for_zero_minutes() {
        assert_eq!(idle_off_after(0), None);
        assert_eq!(idle_off_after(1), Some(Duration::from_secs(60)));
        assert_eq!(idle_off_after(240), Some(Duration::from_secs(14_400)));
    }

    #[test]
    fn set_idle_inhibited_is_a_level_not_a_count() {
        let mut reg = PowerRegistry::default();
        reg.set_idle_inhibited(true);
        reg.set_idle_inhibited(true);
        assert!(reg.idle_inhibited());
        reg.set_idle_inhibited(false);
        assert!(!reg.idle_inhibited());
    }

    #[test]
    fn enqueued_commits_drain_once_in_order() {
        let mut reg = registry(&[("DP-1", Capability::ConnectorDpms)]);
        let off = reg
            .request("DP-1", PowerMode::Off, OffReason::Client)
            .unwrap()
            .unwrap();
        reg.enqueue(vec![off.clone()]);
        assert_eq!(reg.take_pending(), vec![off]);
        assert_eq!(reg.take_pending().len(), 0);
    }

    #[test]
    fn hw_write_mapping_and_wire_values() {
        assert_eq!(hw_write(Capability::None, PowerMode::On), None);
        assert_eq!(
            hw_write(Capability::CrtcActive, PowerMode::Off),
            Some(HwWrite {
                property: PowerProperty::CrtcActive,
                value: 0,
                modeset: false
            })
        );
        assert_eq!(PowerMode::Off.wire(), 0);
        assert_eq!(PowerMode::On.wire(), 1);
    }

    #[test]
    fn release_delay_is_remaining_idle_time_and_zero_when_due() {
        let after = Duration::from_secs(600);
        assert_eq!(
            release_delay(Duration::from_secs(100), after),
            Duration::from_secs(500)
        );
        assert_eq!(release_delay(after, after), Duration::ZERO);
        assert_eq!(
            release_delay(Duration::from_secs(3600), after),
            Duration::ZERO,
            "long video playback: release turns off immediately"
        );
    }

    #[test]
    fn has_pending_tracks_queued_wake_while_outputs_are_gated() {
        let mut reg = registry(&[("DP-1", Capability::ConnectorDpms)]);
        reg.request("DP-1", PowerMode::Off, OffReason::Idle)
            .unwrap();
        reg.finish_apply("DP-1", PowerMode::Off, true).unwrap();
        assert!(!reg.has_pending());
        let woke = reg.input_activity();
        reg.enqueue(woke);
        assert!(reg.has_pending(), "input wake is queued for commit_power");
        assert!(!reg.frame_allowed("DP-1"), "frames stay gated until commit");
        reg.take_pending();
        assert!(!reg.has_pending());
    }

    #[test]
    fn disconnect_discards_queued_writes_for_that_output_only() {
        let mut reg = registry(&[
            ("DP-1", Capability::ConnectorDpms),
            ("HDMI-A-1", Capability::ConnectorDpms),
        ]);
        let stale = reg
            .request("DP-1", PowerMode::Off, OffReason::Client)
            .unwrap()
            .unwrap();
        let other = reg
            .request("HDMI-A-1", PowerMode::Off, OffReason::Client)
            .unwrap()
            .unwrap();
        reg.enqueue(vec![stale, other.clone()]);
        reg.disconnect("DP-1");
        reg.register("DP-1", Capability::ConnectorDpms);
        assert_eq!(reg.take_pending(), vec![other]);
        assert_eq!(reg.applied_mode("DP-1"), Some(PowerMode::On));
    }

    #[test]
    fn hardware_reset_keeps_client_off_and_queues_the_wake_back_to_target() {
        let mut reg = registry(&[("DP-1", Capability::ConnectorDpms)]);
        reg.request("DP-1", PowerMode::Off, OffReason::Client)
            .unwrap();
        reg.finish_apply("DP-1", PowerMode::Off, true).unwrap();
        // The rebuilt modeset lights the panel, so the hardware is On while the client wants Off.
        let apply = reg
            .hardware_reset("DP-1")
            .expect("target Off differs from fresh On hardware");
        assert_eq!(apply.mode, PowerMode::Off);
        assert_eq!(reg.target_mode("DP-1"), Some(PowerMode::Off));
        assert!(!reg.frame_allowed("DP-1"));
    }

    #[test]
    fn hardware_reset_catch_up_preserves_target_on_failure_and_clears_on_success() {
        let mut reg = registry(&[("DP-1", Capability::ConnectorDpms)]);
        reg.request("DP-1", PowerMode::Off, OffReason::Client)
            .unwrap();
        assert_eq!(reg.finish_apply("DP-1", PowerMode::Off, true), Ok(None));
        assert_eq!(reg.hardware_reset("DP-1").unwrap().mode, PowerMode::Off);
        assert_eq!(reg.finish_apply("DP-1", PowerMode::Off, false), Ok(None));
        assert_eq!(reg.target_mode("DP-1"), Some(PowerMode::Off));

        assert_eq!(reg.hardware_reset("DP-1").unwrap().mode, PowerMode::Off);
        assert_eq!(reg.finish_apply("DP-1", PowerMode::Off, true), Ok(None));
        assert!(!reg.outputs["DP-1"].catch_up);
    }

    #[test]
    fn hardware_reset_with_matching_target_issues_nothing() {
        let mut reg = registry(&[("DP-1", Capability::ConnectorDpms)]);
        assert_eq!(reg.hardware_reset("DP-1"), None);
        assert_eq!(reg.applied_mode("DP-1"), Some(PowerMode::On));
        assert_eq!(reg.hardware_reset("HDMI-A-1"), None);
    }
}
