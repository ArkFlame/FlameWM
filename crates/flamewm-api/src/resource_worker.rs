//! Caller-driven coordination of resource policy and sampling.

use crate::resource_policy::{
    ClassWeights, Policy, PriorityClass, ResourcePlan, SessionId, WindowResourceSnapshot,
};
use crate::resource_sampler::{self, Decision, Input, SamplerState, Stamp};

/// Resource control preferences.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Prefs {
    /// Whether resource control is enabled.
    pub enabled: bool,
    /// Whether quota control is explicitly permitted.
    pub quota_opt_in: bool,
    /// Weights to write per class, or `None` to write none (the Off profile).
    pub class_weights: Option<ClassWeights>,
    /// Share of each quota period, in percent, that a background quota may take.
    pub quota_percent: u8,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            enabled: false,
            quota_opt_in: false,
            class_weights: Some(ClassWeights::BALANCED),
            // Matches the `backgroundQuotaPercent` settings default.
            quota_percent: 10,
        }
    }
}

/// Work to be performed by the resource owner.
#[derive(Clone, Debug)]
pub enum Action {
    /// Restore all owned resources and report individual lease acknowledgements.
    ReleaseAll,
    /// Apply a policy plan using each priority class's weight.
    ApplyPolicy(ResourcePlan),
    /// Apply sampler releases before quota changes and perform requested reads.
    Sample(Decision),
    /// Obtain a fresh policy snapshot by this monotonic deadline.
    ReadFacts { deadline_ms: u64 },
}

/// Serializes policy and sampler decisions for one session.
pub struct Coordinator {
    policy: Policy,
    sampler: SamplerState,
    prefs: Prefs,
    conflict: bool,
    stopped: bool,
    plan: Option<ResourcePlan>,
    sampler_ready: bool,
    sampler_generation: Option<u64>,
}

impl Coordinator {
    /// Creates a coordinator for one session and demotion delay.
    #[must_use]
    pub fn new(session: SessionId, demotion_ms: u64, prefs: Prefs) -> Self {
        Self {
            policy: Policy::new(session, demotion_ms),
            sampler: SamplerState::default(),
            prefs,
            conflict: false,
            stopped: false,
            plan: None,
            sampler_ready: false,
            sampler_generation: None,
        }
    }

    /// Observes fresh window facts and returns the resulting work.
    pub fn on_snapshot(&mut self, snapshot: &WindowResourceSnapshot, now_ms: u64) -> Vec<Action> {
        if self.gated() {
            return self.release_all();
        }
        let Ok(decision) = self.policy.observe(snapshot, now_ms) else {
            return self.release_all();
        };
        let release = self.plan.as_ref().is_some_and(|old| {
            old.units.iter().any(|(id, unit)| {
                decision
                    .plan
                    .units
                    .get(id)
                    .is_none_or(|new| unit.cap_eligible && !new.cap_eligible)
            })
        });
        self.sampler_ready = false;
        self.plan = Some(decision.plan.clone());
        let mut actions = Vec::new();
        if release || !snapshot.enabled {
            actions.extend(self.revoke());
        }
        actions.push(Action::ApplyPolicy(decision.plan));
        if let Some(deadline_ms) = decision.next_deadline_ms {
            actions.push(Action::ReadFacts { deadline_ms });
        }
        actions
    }

    /// Advances the sampler using facts or results supplied by the owner.
    pub fn on_sample(&mut self, mut input: Input) -> Vec<Action> {
        if matches!(&input, Input::ReleaseAck { .. } | Input::QuotaAck { .. }) {
            return self.on_ack(input);
        }
        if self.gated() {
            return self.release_all();
        }
        let mut expected = None;
        if let Input::Snapshot(context) = &mut input {
            let Some(plan) = &self.plan else {
                return Vec::new();
            };
            let current = Stamp {
                session: plan.session.clone(),
                generation: plan.generation,
            };
            if context.stamp != current
                || self
                    .sampler_generation
                    .is_some_and(|last| context.stamp.generation <= last)
            {
                return Vec::new();
            }
            // Quota sampling is gated on an actual fullscreen boost target, not the
            // app-identity-free presentation bit: an opted-out, excluded or untouchable
            // fullscreen window must not open the quota lane for other units.
            context.active &= plan
                .units
                .values()
                .any(|unit| unit.class == PriorityClass::FullscreenBoost);
            context.quota_opt_in &= self.prefs.quota_opt_in;
            for unit in &mut context.units {
                if let Some(desired) = plan.units.get(&unit.key) {
                    unit.class = desired.class;
                    unit.visibility_known &= desired.cap_eligible;
                } else {
                    unit.excluded = true;
                }
            }
            expected = Some(context.stamp.clone());
            self.sampler_generation = Some(context.stamp.generation);
            self.sampler_ready = true;
        } else if !self.sampler_ready {
            return Vec::new();
        }
        let mut decision = resource_sampler::advance(&mut self.sampler, input);
        if expected.is_some() && decision.plan.stamp != expected {
            self.plan = None;
            self.sampler_ready = false;
            for quota in std::mem::take(&mut decision.plan.normal) {
                let _ = resource_sampler::advance(
                    &mut self.sampler,
                    Input::QuotaAck {
                        stamp: quota.stamp,
                        unit: quota.unit,
                        lease: quota.lease,
                        ok: false,
                    },
                );
            }
            return vec![Action::ReleaseAll];
        }
        vec![Action::Sample(decision)]
    }

    /// Reports a sampler mutation acknowledgement.
    ///
    /// Urgent restores are always returned, even when quota changes are rejected.
    pub fn on_ack(&mut self, ack: Input) -> Vec<Action> {
        if !matches!(&ack, Input::ReleaseAck { .. } | Input::QuotaAck { .. }) {
            return Vec::new();
        }
        let mut decision = resource_sampler::advance(&mut self.sampler, ack);
        if self.gated() || !self.prefs.quota_opt_in || !self.sampler_ready {
            for quota in std::mem::take(&mut decision.plan.normal) {
                let mut rejected = resource_sampler::advance(
                    &mut self.sampler,
                    Input::QuotaAck {
                        stamp: quota.stamp,
                        unit: quota.unit,
                        lease: quota.lease,
                        ok: false,
                    },
                );
                decision.plan.urgent.append(&mut rejected.plan.urgent);
            }
            decision.read.clear();
            decision.next_wake_us = None;
        }
        vec![Action::Sample(decision)]
    }

    /// Updates conflict state and releases resources when a conflict appears.
    pub fn on_conflict(&mut self, conflict: bool) -> Vec<Action> {
        self.conflict = conflict;
        if conflict {
            self.release_all()
        } else {
            Vec::new()
        }
    }

    /// Stops future work and requests restoration of all resources.
    pub fn on_shutdown(&mut self) -> Vec<Action> {
        self.stopped = true;
        self.release_all()
    }

    fn gated(&self) -> bool {
        self.stopped || self.conflict || !self.prefs.enabled
    }

    fn release_all(&mut self) -> Vec<Action> {
        self.plan = None;
        self.sampler_ready = false;
        self.revoke()
    }

    /// Revokes every sampler lease so the owner receives urgent releases for each one, then
    /// restores the policy-level state. The sampler is advanced here, not on a later snapshot,
    /// so a lease cannot outlive the decision that ended it.
    fn revoke(&mut self) -> Vec<Action> {
        let decision = resource_sampler::advance(&mut self.sampler, Input::Revoke);
        vec![Action::ReleaseAll, Action::Sample(decision)]
    }
}
