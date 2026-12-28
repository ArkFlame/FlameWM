//! Pure, caller-driven resource sampling and quota admission.
//!
//! The owner supplies complete snapshots and one result per requested read, reports
//! cancelled quota requests as failed acknowledgements, and reconciles leases
//! before replacing the state for a new session. It must revalidate all backend
//! safety, hierarchy, property, scheduler and recovery requirements before writes.

use std::collections::{BTreeMap, BTreeSet};

use crate::resource_policy::{
    MAX_IDENTITY_BYTES, MAX_SNAPSHOT_ITEMS, PriorityClass, SessionId, UnitId,
};

const K: usize = 8;
const SECOND: u64 = 1_000_000;
const FRESH: u64 = 4 * SECOND;

/// A session and its strictly increasing policy generation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stamp {
    /// The session epoch.
    pub session: SessionId,
    /// The policy generation within the session.
    pub generation: u64,
}

/// An opaque token identifying a journaled quota lease.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct LeaseToken(pub String);

/// A complete, verified unit eligibility observation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnitFacts {
    /// Identity including the cgroup incarnation.
    pub key: UnitId,
    /// Strongest class across all members and descendants.
    pub class: PriorityClass,
    /// Identity and same-session membership are verified.
    pub verified: bool,
    /// The unit is exclusive and disjoint from every other admitted unit.
    pub exclusive: bool,
    /// Visibility is known for every member.
    pub visibility_known: bool,
    /// Any member or scope is excluded from control.
    pub excluded: bool,
    /// The weight policy has been applied and acknowledged.
    pub weight_applied: bool,
}

impl UnitFacts {
    fn eligible(&self) -> bool {
        self.class == PriorityClass::Background
            && self.verified
            && self.exclusive
            && self.visibility_known
            && !self.excluded
            && self.weight_applied
    }
}

/// CPU pressure notification or availability, supplied by the backend.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PsiState {
    /// A CPU some-pressure trigger fired.
    TriggeredSome,
    /// A CPU full-pressure trigger fired.
    TriggeredFull,
    /// No trigger fired.
    Quiet,
    /// Trigger monitoring is unavailable.
    Unavailable,
}

/// Length of one quota period, in microseconds.
const QUOTA_PERIOD_US: u64 = 100_000;

/// Complete current policy facts; quota opt-in defaults to false.
#[derive(Clone, Debug)]
pub struct Context {
    /// Current session and generation.
    pub stamp: Stamp,
    /// Current monotonic time in microseconds.
    pub now_us: u64,
    /// Interactive, unlocked, enabled session with fullscreen boost active.
    pub active: bool,
    /// Explicit permission to consider quotas.
    pub quota_opt_in: bool,
    /// Share of each quota period a background quota may take, in percent; clamped to 1..=100.
    pub quota_percent: u8,
    /// Recovery and the durable lease journal are ready.
    pub recovery_ready: bool,
    /// Conservative effective capacity after all ancestor constraints.
    pub capacity_cores: Option<f64>,
    /// Complete unit inventory with unit-wide safety facts.
    pub units: Vec<UnitFacts>,
    /// Pressure event or monitoring state.
    pub psi: PsiState,
}

/// One monotonic cgroup CPU usage counter.
#[derive(Clone, Debug)]
pub struct Counter {
    /// Verified unit identity.
    pub unit: UnitId,
    /// Stamp attached to the read request.
    pub stamp: Stamp,
    /// Monotonic read time in microseconds.
    pub at_us: u64,
    /// Cumulative cgroup CPU usage in microseconds.
    pub usage_usec: u64,
}

/// Inputs serialized by the sampling owner.
#[derive(Clone, Debug)]
pub enum Input {
    /// A complete, newer policy snapshot.
    Snapshot(Context),
    /// Results of reads requested under this stamp; errors identify failed units.
    Samples {
        stamp: Stamp,
        values: Vec<Result<Counter, UnitId>>,
    },
    /// A sampling deadline or immediate wake.
    Tick { stamp: Stamp, now_us: u64 },
    /// Completion of a conditional restore or confirmed ownership yield.
    ReleaseAck {
        stamp: Stamp,
        unit: UnitId,
        lease: LeaseToken,
        ok: bool,
    },
    /// Completion of a requested quota mutation.
    QuotaAck {
        stamp: Stamp,
        unit: UnitId,
        lease: LeaseToken,
        ok: bool,
    },
    /// The owner is revoking every held lease. Returns urgent releases and admits nothing.
    Revoke,
}

/// An urgent conditional restore of a journaled lease.
#[derive(Clone, Debug)]
pub struct Release {
    /// The unit whose lease must be restored or yielded.
    pub unit: UnitId,
    /// The original lease token, retained across generations.
    pub lease: LeaseToken,
}

/// A quota request requiring backend safety and property revalidation.
#[derive(Clone, Debug)]
pub struct QuotaChange {
    /// The eligible unit.
    pub unit: UnitId,
    /// The requesting generation.
    pub stamp: Stamp,
    /// Token the backend must use for its durable lease.
    pub lease: LeaseToken,
    /// Quota in microseconds per period.
    pub quota_us: u64,
    /// Period in microseconds.
    pub period_us: u64,
}

/// An acknowledged-state delta with an urgent release lane.
#[derive(Clone, Debug)]
pub struct ResourcePlanDelta {
    /// Current policy stamp, if a snapshot has been accepted.
    pub stamp: Option<Stamp>,
    /// Releases to drain before any normal work.
    pub urgent: Vec<Release>,
    /// New quota requests, absent while any release is outstanding.
    pub normal: Vec<QuotaChange>,
}

/// Sampling, actuation and scheduling instructions for the owner.
#[derive(Clone, Debug)]
pub struct Decision {
    /// Delta against acknowledged and pending leases.
    pub plan: ResourcePlanDelta,
    /// Units to read, with no more than 24 per tick.
    pub read: Vec<UnitId>,
    /// Absolute monotonic deadline, or event-only waiting.
    pub next_wake_us: Option<u64>,
    /// A mutation failed and recovery must be re-established.
    pub degraded: bool,
}

#[derive(Default)]
struct Observation {
    baseline: Option<(u64, u64)>,
    rate: Option<(u64, f64)>,
    hot: u8,
    low: u8,
}

/// Bounded state for one session; reconcile its leases before creating a new instance.
#[derive(Default)]
pub struct SamplerState {
    context: Option<Context>,
    observations: BTreeMap<UnitId, Observation>,
    ranked: Vec<UnitId>,
    cursor: Option<UnitId>,
    leases: BTreeMap<UnitId, LeaseToken>,
    releases: BTreeSet<(UnitId, LeaseToken)>,
    pending: Option<(Stamp, UnitId, LeaseToken)>,
    next_token: u64,
    admissions: usize,
    capacity_streak: u8,
    quiet_ticks: u8,
    deadline: Option<u64>,
    last_time: u64,
    degraded: bool,
}

impl SamplerState {
    fn release(&mut self, key: &UnitId) {
        if let Some(token) = self.leases.remove(key) {
            self.releases.insert((key.clone(), token));
            if let Some(observation) = self.observations.get_mut(key) {
                *observation = Observation::default();
            }
        }
    }

    fn eligible(&self, key: &UnitId) -> bool {
        self.context.as_ref().is_some_and(|ctx| {
            ctx.units.iter().any(|unit| &unit.key == key)
                && ctx
                    .units
                    .iter()
                    .filter(|unit| &unit.key == key)
                    .all(UnitFacts::eligible)
        })
    }

    /// Every eligible key in one pass over the inventory. A key is eligible when it appears and
    /// all of its facts are eligible; calling [`Self::eligible`] per unit is quadratic in the
    /// inventory, which can hold thousands of units.
    fn eligible_keys(&self) -> BTreeSet<UnitId> {
        let Some(ctx) = self.context.as_ref() else {
            return BTreeSet::new();
        };
        let mut verdict: BTreeMap<&UnitId, bool> = BTreeMap::new();
        for unit in &ctx.units {
            verdict
                .entry(&unit.key)
                .and_modify(|all| *all &= unit.eligible())
                .or_insert_with(|| unit.eligible());
        }
        verdict
            .into_iter()
            .filter(|(_, all)| *all)
            .map(|(key, _)| key.clone())
            .collect()
    }

    /// A unit is a quota candidate when its sustained rate is hot or it already holds a lease.
    fn hot_or_leased(&self, key: &UnitId) -> bool {
        self.observations.get(key).is_some_and(|obs| obs.hot >= 2) || self.leases.contains_key(key)
    }

    fn gated(&self) -> bool {
        !self.degraded
            && self.context.as_ref().is_some_and(|ctx| {
                ctx.active
                    && ctx.quota_opt_in
                    && ctx.recovery_ready
                    && ctx.capacity_cores.is_some_and(|c| c.is_finite() && c > 0.0)
            })
    }

    fn refresh(&mut self, now: u64) {
        let eligible = self.eligible_keys();
        self.observations.retain(|key, _| eligible.contains(key));
        for obs in self.observations.values_mut() {
            if obs
                .rate
                .is_some_and(|(at, _)| now.checked_sub(at).is_none_or(|age| age > FRESH))
            {
                *obs = Observation::default();
            }
        }
        let mut ranked: Vec<(UnitId, f64)> = Vec::new();
        for (key, obs) in &self.observations {
            if let Some((at, rate)) = obs.rate
                && now.checked_sub(at).is_some_and(|age| age <= FRESH)
            {
                let index = ranked.partition_point(|(other, value)| {
                    value.total_cmp(&rate).is_gt() || (*value == rate && other < key)
                });
                if index < K {
                    ranked.insert(index, (key.clone(), rate));
                    ranked.truncate(K);
                }
            }
        }
        self.ranked = ranked.into_iter().map(|(key, _)| key).collect();
        let keep: BTreeSet<_> = self.ranked.iter().cloned().collect();
        let gated = self.gated();
        let release: Vec<_> = self
            .leases
            .keys()
            .filter(|key| {
                !gated
                    || !eligible.contains(*key)
                    || !keep.contains(*key)
                    || self.observations.get(*key).is_none_or(|obs| obs.low >= 3)
            })
            .cloned()
            .collect();
        for key in release {
            self.release(&key);
        }
    }

    fn limit(&mut self) {
        let capacity = self
            .context
            .as_ref()
            .and_then(|c| c.capacity_cores)
            .filter(|c| c.is_finite() && *c > 0.0)
            .unwrap_or(0.0);
        let budget = (0.2 * capacity).min(0.8);
        let maximum = (0..=K)
            .take_while(|n| (*n as f64) * 0.1 <= budget)
            .last()
            .unwrap_or(0);
        self.admissions = self.admissions.min(maximum);
        let hot = self
            .ranked
            .iter()
            .filter(|key| self.hot_or_leased(key))
            .count();
        self.admissions = self.admissions.min(hot);
        let selected: BTreeSet<_> = self
            .ranked
            .iter()
            .filter(|key| self.hot_or_leased(key))
            .take(self.admissions)
            .cloned()
            .collect();
        let release: Vec<_> = self
            .leases
            .keys()
            .filter(|key| !selected.contains(*key))
            .cloned()
            .collect();
        for key in release {
            self.release(&key);
        }
    }
}

/// Advance the sampler using one serialized input and caller-supplied time.
#[must_use]
pub fn advance(state: &mut SamplerState, input: Input) -> Decision {
    let mut read = Vec::new();
    let mut normal = Vec::new();
    let mut revoked = false;
    match input {
        Input::Revoke => {
            revoked = true;
            let held: Vec<UnitId> = state.leases.keys().cloned().collect();
            for key in held {
                state.release(&key);
            }
        }
        Input::Snapshot(mut ctx) => {
            let valid = state.context.as_ref().is_none_or(|old| {
                ctx.stamp.session == old.stamp.session
                    && ctx.stamp.generation > old.stamp.generation
                    && ctx.now_us >= state.last_time
            }) && ctx.stamp.session.0.len() <= MAX_IDENTITY_BYTES;
            if valid {
                if ctx.units.len() > MAX_SNAPSHOT_ITEMS
                    || ctx.units.iter().any(|unit| {
                        unit.key.manager.len() > MAX_IDENTITY_BYTES
                            || unit.key.unit.len() > MAX_IDENTITY_BYTES
                            || unit.key.cgroup_identity.len() > MAX_IDENTITY_BYTES
                    })
                {
                    ctx.active = false;
                    ctx.units = Vec::new();
                }
                let now = ctx.now_us;
                if state
                    .context
                    .as_ref()
                    .is_some_and(|old| !old.recovery_ready)
                    && ctx.recovery_ready
                    && state.releases.is_empty()
                {
                    state.degraded = false;
                }
                let wake =
                    state.context.as_ref().is_none_or(|old| {
                        old.active != ctx.active
                            || old.quota_opt_in != ctx.quota_opt_in
                            || old.quota_percent != ctx.quota_percent
                            || old.recovery_ready != ctx.recovery_ready
                            || old.capacity_cores != ctx.capacity_cores
                            || old.units != ctx.units
                    }) || matches!(ctx.psi, PsiState::TriggeredSome | PsiState::TriggeredFull);
                state.last_time = now;
                state.context = Some(ctx);
                state.refresh(now);
                state.limit();
                if state.gated() {
                    let capacity = state
                        .context
                        .as_ref()
                        .and_then(|c| c.capacity_cores)
                        .unwrap_or(0.0);
                    if state.admissions < K
                        && capacity >= (state.admissions + 1) as f64 * 0.5 + 0.25
                    {
                        state.capacity_streak = state.capacity_streak.saturating_add(1);
                        let hot = state
                            .ranked
                            .iter()
                            .filter(|key| state.hot_or_leased(key))
                            .count();
                        if state.capacity_streak >= 2 && state.admissions < hot {
                            state.admissions += 1;
                            state.capacity_streak = 0;
                            state.limit();
                        }
                    } else {
                        state.capacity_streak = 0;
                    }
                } else {
                    state.admissions = 0;
                    state.capacity_streak = 0;
                }
                if state.context.as_ref().is_some_and(|c| c.active) {
                    if wake {
                        state.quiet_ticks = 0;
                        state.deadline = Some(now);
                    } else if let Some(deadline) = state.deadline.as_mut() {
                        *deadline = (*deadline).max(now);
                    }
                } else {
                    state.deadline = None;
                }
            }
        }
        Input::Samples { stamp, values } => {
            if state.context.as_ref().is_some_and(|ctx| ctx.stamp == stamp) {
                // One inventory pass for the whole batch; `eligible` per sample would rescan
                // the inventory for every unit.
                let eligible = state.eligible_keys();
                let mut seen = BTreeSet::new();
                let mut latest = state.last_time;
                for value in values {
                    let key = match &value {
                        Ok(counter) => &counter.unit,
                        Err(key) => key,
                    };
                    if !eligible.contains(key) || !seen.insert(key.clone()) {
                        continue;
                    }
                    let key = key.clone();
                    let valid = match value {
                        Ok(counter) if counter.stamp == stamp => {
                            latest = latest.max(counter.at_us);
                            let obs = state.observations.entry(key.clone()).or_default();
                            match obs.baseline {
                                Some((at, usage))
                                    if counter.at_us > at && counter.usage_usec >= usage =>
                                {
                                    let rate = (counter.usage_usec - usage) as f64
                                        / (counter.at_us - at) as f64;
                                    obs.hot = if rate > 0.30 {
                                        obs.hot.saturating_add(1)
                                    } else {
                                        0
                                    };
                                    obs.low = if rate < 0.08 {
                                        obs.low.saturating_add(1)
                                    } else {
                                        0
                                    };
                                    obs.rate = Some((counter.at_us, rate));
                                    obs.baseline = Some((counter.at_us, counter.usage_usec));
                                    true
                                }
                                previous => {
                                    *obs = Observation::default();
                                    if previous.is_none_or(|(at, _)| counter.at_us > at) {
                                        obs.baseline = Some((counter.at_us, counter.usage_usec));
                                    }
                                    false
                                }
                            }
                        }
                        _ => {
                            state.observations.remove(&key);
                            false
                        }
                    };
                    if !valid {
                        state.release(&key);
                    }
                }
                state.last_time = latest;
                state.refresh(latest);
                if let Some(deadline) = state.deadline.as_mut() {
                    *deadline = (*deadline).max(latest);
                    if state.observations.values().any(|obs| obs.hot > 0)
                        && let Some(next) = latest.checked_add(SECOND)
                    {
                        *deadline = (*deadline).min(next);
                    }
                }
                state.limit();
            }
        }
        Input::Tick { stamp, now_us } => {
            if state
                .context
                .as_ref()
                .is_some_and(|ctx| ctx.stamp == stamp && ctx.active)
                && now_us >= state.last_time
            {
                state.last_time = now_us;
                state.refresh(now_us);
                state.limit();
                let mut keys = BTreeSet::new();
                keys.extend(state.ranked.iter().cloned());
                keys.extend(state.leases.keys().cloned());
                let eligible: Vec<_> = state.eligible_keys().into_iter().collect();
                let start = state
                    .cursor
                    .as_ref()
                    .map_or(0, |cursor| eligible.partition_point(|key| key <= cursor));
                let mut visited = 0;
                for key in eligible.iter().cycle().skip(start).take(eligible.len()) {
                    if !keys.contains(key) {
                        keys.insert(key.clone());
                        visited += 1;
                        state.cursor = Some(key.clone());
                        if visited == K {
                            break;
                        }
                    }
                }
                read = keys.into_iter().take(3 * K).collect();
                let busy =
                    !state.leases.is_empty() || state.observations.values().any(|o| o.hot > 0);
                state.quiet_ticks = if busy {
                    0
                } else {
                    state.quiet_ticks.saturating_add(1)
                };
                let delay = match state.quiet_ticks {
                    0..=2 => 1,
                    3 => 5,
                    4 => 10,
                    _ => 15,
                };
                state.deadline = now_us.checked_add(delay * SECOND);
            }
        }
        Input::ReleaseAck {
            stamp,
            unit,
            lease,
            ok,
        } => {
            if state.context.as_ref().is_some_and(|ctx| {
                stamp.session == ctx.stamp.session && stamp.generation <= ctx.stamp.generation
            }) {
                if ok {
                    state.releases.remove(&(unit, lease));
                } else if state.releases.contains(&(unit, lease)) {
                    state.degraded = true;
                }
            }
        }
        Input::QuotaAck {
            stamp,
            unit,
            lease,
            ok,
        } => {
            if state.pending.as_ref().is_some_and(|pending| {
                pending.0 == stamp && pending.1 == unit && pending.2 == lease
            }) {
                state.pending = None;
                if ok {
                    state.leases.insert(unit.clone(), lease);
                    if state.context.as_ref().is_none_or(|ctx| ctx.stamp != stamp)
                        || !state.gated()
                        || !state.eligible(&unit)
                        || !state.ranked.contains(&unit)
                    {
                        state.release(&unit);
                    }
                    state.limit();
                } else {
                    state.degraded = true;
                }
            }
        }
    }
    if state.degraded {
        state.refresh(state.last_time);
    }
    if !revoked && state.gated() && state.releases.is_empty() && state.pending.is_none() {
        let occupied = state.leases.len();
        if occupied < state.admissions
            && let Some(key) = state
                .ranked
                .iter()
                .find(|key| {
                    !state.leases.contains_key(*key)
                        && state.observations.get(*key).is_some_and(|obs| obs.hot >= 2)
                })
                .cloned()
            && let (Some(ctx), Some(next)) =
                (state.context.as_ref(), state.next_token.checked_add(1))
        {
            state.next_token = next;
            let stamp = ctx.stamp.clone();
            let lease = LeaseToken(format!("{}:{}:{next}", stamp.session.0, stamp.generation));
            state.pending = Some((stamp.clone(), key.clone(), lease.clone()));
            normal.push(QuotaChange {
                unit: key,
                stamp,
                lease,
                quota_us: QUOTA_PERIOD_US * u64::from(ctx.quota_percent.clamp(1, 100)) / 100,
                period_us: QUOTA_PERIOD_US,
            });
        }
    }
    let urgent = state
        .releases
        .iter()
        .map(|(unit, lease)| Release {
            unit: unit.clone(),
            lease: lease.clone(),
        })
        .collect();
    Decision {
        plan: ResourcePlanDelta {
            stamp: state.context.as_ref().map(|c| c.stamp.clone()),
            urgent,
            normal,
        },
        read,
        next_wake_us: state.deadline,
        degraded: state.degraded,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(name: &str) -> UnitId {
        UnitId {
            manager: "systemd".into(),
            unit: name.into(),
            cgroup_identity: format!("cg-{name}"),
            generation: 1,
        }
    }

    fn facts(unit: UnitId, weight_applied: bool) -> UnitFacts {
        UnitFacts {
            key: unit,
            class: PriorityClass::Background,
            verified: true,
            exclusive: true,
            visibility_known: true,
            excluded: false,
            weight_applied,
        }
    }

    #[test]
    fn eligible_keys_need_every_fact_set_for_a_key_to_be_eligible() {
        let state = SamplerState {
            context: Some(Context {
                stamp: Stamp {
                    session: SessionId("session".into()),
                    generation: 1,
                },
                now_us: 0,
                active: true,
                quota_opt_in: true,
                quota_percent: 10,
                recovery_ready: true,
                capacity_cores: Some(2.0),
                units: vec![
                    facts(key("a"), true),
                    facts(key("b"), true),
                    facts(key("b"), false),
                    facts(key("c"), false),
                ],
                psi: PsiState::Quiet,
            }),
            ..SamplerState::default()
        };
        let eligible: Vec<UnitId> = state.eligible_keys().into_iter().collect();
        assert_eq!(eligible, vec![key("a")]);
        assert!(state.eligible(&key("a")));
        assert!(!state.eligible(&key("b")));
    }
}
