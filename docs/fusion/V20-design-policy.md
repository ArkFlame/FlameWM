# V20 pure resource policy: source proposal

Status: proposed source only; not built, tested, or integrated. Route: source-first,
semantic modularization, and Rust systems. Workspace version: 0.2.47.

## Owner and integration

Recommend `crates/flamewm-api/src/resource_policy.rs`, exported by its facade.
`flamewm-api` is an existing engine-neutral contract crate used by both WM
sessions and the shell; the proposed module uses only `std`. It does not acquire
events, establish identities, write resources, or depend on either compositor,
the shell, a backend, or a runtime. The WM remains authoritative for window
facts; a single off-thread policy owner consumes complete normalized snapshots.
The Linux resource backend and lease/recovery owner consume its plans, not the
other way around. Adding the module and updating the canonical owner index are
future integration work, not changes made by this proposal.

Review fix: `flamewm-api` is a dependency leaf among workspace crates, not a
types-only or `no_std` crate: its production manifest depends on `serde` with
`std`, and it already owns pure shared policy such as workspace and motion.
Both WM crates and the shell depend on it. No compositor, backend, or other
heavy dependency is needed for this module. `docs/ARCHITECTURE.md` explicitly
places shared product policy there; the canonical owner index does not yet name
resource policy, and the exceptions file does not grant this proposed module
an exception. The future owner-index update must name this single pure owner
and distinguish it from the platform facade and Linux actuation owner.

Review fix: the workspace inherits Rust edition 2024 and MSRV 1.89 from
`Cargo.toml`; `rust-toolchain.toml` selects an unpinned nightly. This module
also uses Rust 2021-compatible syntax and requires `std`; it is not a `no_std`
proposal. The code is source-reviewed, not compiled.

The snapshot producer must aggregate **all** members of each resource unit,
including windowless descendants, and verify the unit identity and session. An
incomplete membership inventory, unknown identity, cross-session member, or
shared unit is represented by `Untouchable`; do not infer safety from a window
identifier. `Critical` is only for positively identified protected members.
An exclusion is a unit-wide veto, not just removal of one window from voting.
The caller resolves per-app exclusions and fullscreen opt-outs before constructing
the snapshot. `visibility` means actual scene visibility, not merely mapped or
on the current workspace; uncertain occlusion is `Unknown`.

Output and window rectangles are in one authoritative logical coordinate space.
`Fullscreen` is an authoritative fullscreen state, not a geometry guess:
maximized, snapped, and detached/borderless windows use `Other`. Coverage
requires the whole nonempty powered output, not just intersection. Window
visibility and mapping must both be positively known. A window may cover more
than one output. Missing geometry or output information never grants boost.
Fullscreen opt-out prevents boost but not the foreground class.

The current `crates/flamewm-shell/src/game_mode.rs` has a separate two-boolean
detector and edge state. Replace its decision with the immediate
`ResourcePlan::fullscreen_active` projection of this module, and drive the
existing enter/exit consumers from changes to that projection; remove the
independent detector and duplicate desktop predicate after both sessions publish
the typed fact. Keep shell-specific edge adaptation only if needed by callers.
This projection is based on window facts, independent of whether the app's
resource unit can be safely modified or has opted out of a resource boost.
It changes immediately rather than waiting for resource demotion debounce.
This intentionally tightens the old focused/fullscreen-only detection; preserve
existing consumers while integrating the richer authoritative facts.

## State and actuation contract

Each snapshot is complete for one session epoch; generations strictly increase
within that epoch and must never wrap. A new epoch requires a new `Policy`
instance only after the old instance has produced a release plan and its leases
have been restored or recovery has taken ownership. Duplicate or older
generations are rejected without changing state. A snapshot with an inactive or
unknown seat, locked or unknown lock state, or disabled policy releases all
resource control immediately. Loss of a previously powered output releases all
control for that snapshot; the next fresh snapshot can establish a new plan.
Unknown output inventory releases control rather than assuming absence.

`observe` is called on every accepted snapshot and at the returned deadline
using a **fresh, strictly newer** complete snapshot. Time is monotonic
milliseconds supplied by the owner. A backwards clock observation is rejected.
The owner schedules at most one shared deadline, not one timer per window.
Demotions require a continuous unchanged lower target until the deadline;
promotion, veto, disappearance, and releases are immediate. The old class may
remain during debounce, but cap eligibility always follows the current
observation immediately. Unknown visibility vetoes caps for the whole unit.

Review fix: an uncertain mapping, visibility, or focus fact must not classify a
window as `Background`. In the absence of a positively stronger class, use
`Visible` conservatively and veto caps. Once uncertainty clears, an actual
demotion follows the normal debounce.

Plans are desired weight classifications, not successful writes. `diff` compares
the last acknowledged plan against a new desired plan and emits releases first,
then sets; changing a unit identity releases the old identity. The worker must
discard queued operations from older generations before each mutation and
prioritize release and promotion. A newer plan must be re-diffed against
acknowledged actual lease state, not an optimistically sent plan; release is a
request for the backend's journaled compare-and-restore, not a default weight.
If a stale mutation is already in flight, serialize completion and reconcile
against the newest plan immediately. These fences, verified membership, backend
capabilities, opt-in, sampling, conflict handling, and recovery are mandatory
backend prerequisites; `cap_eligible` alone never authorizes a quota. This
proposal deliberately contains no quota calculation or resource I/O.

## Complete proposed module

```rust
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct SessionId(pub String);

// The backend verifies all fields and supplies a new generation on reuse.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct UnitId {
    pub manager: String,
    pub unit: String,
    pub cgroup_identity: String,
    pub generation: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct OutputId(pub String);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fact {
    Yes,
    No,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowKind {
    Fullscreen,
    Other,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    fn covers(self, other: Self) -> bool {
        self.width > 0
            && self.height > 0
            && other.width > 0
            && other.height > 0
            && i64::from(self.x) <= i64::from(other.x)
            && i64::from(self.y) <= i64::from(other.y)
            && i64::from(self.x) + i64::from(self.width)
                >= i64::from(other.x) + i64::from(other.width)
            && i64::from(self.y) + i64::from(self.height)
                >= i64::from(other.y) + i64::from(other.height)
    }
}

#[derive(Clone, Debug)]
pub struct Output {
    pub id: OutputId,
    pub powered: Fact,
    pub bounds: Option<Rect>,
}

#[derive(Clone, Debug)]
pub struct Window {
    pub mapped: Fact,
    pub visible: Fact,
    pub focused: Fact,
    pub kind: WindowKind,
    pub bounds: Option<Rect>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemberSafety {
    Eligible,
    Critical,
    Untouchable,
}

#[derive(Clone, Debug)]
pub struct App {
    // None means identity or scope is not proven. Such an app is not writable.
    pub unit: Option<UnitId>,
    pub safety: MemberSafety,
    pub excluded: bool,
    pub fullscreen_opt_out: bool,
    pub windows: Vec<Window>,
}

#[derive(Clone, Debug)]
pub struct WindowResourceSnapshot {
    pub session: SessionId,
    pub generation: u64,
    pub enabled: bool,
    pub seat_active: Fact,
    pub locked: Fact,
    // No inventory means output state is uncertain, not an empty output set.
    pub outputs: Option<Vec<Output>>,
    pub apps: Vec<App>,
}

// Ordering is the explicit strongest-class-wins precedence.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PriorityClass {
    Background,
    Visible,
    Foreground,
    FullscreenBoost,
    Critical,
}

impl PriorityClass {
    pub const fn weight(self) -> u16 {
        match self {
            Self::Background => 50,
            Self::Visible => 200,
            Self::Foreground => 500,
            Self::FullscreenBoost => 2000,
            Self::Critical => 1000,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnitPlan {
    pub class: PriorityClass,
    pub cap_eligible: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourcePlan {
    pub session: SessionId,
    pub generation: u64,
    pub fullscreen_active: bool,
    pub units: BTreeMap<UnitId, UnitPlan>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    Release(UnitId),
    Set(UnitId, UnitPlan),
}

impl ResourcePlan {
    // Call only within one session epoch; cross-epoch recovery is external.
    pub fn diff(&self, next: &Self) -> Option<Vec<Change>> {
        if self.session != next.session || next.generation <= self.generation {
            return None;
        }
        let mut changes = Vec::new();
        for id in self.units.keys() {
            if !next.units.contains_key(id) {
                changes.push(Change::Release(id.clone()));
            }
        }
        // Releasing a quota is urgent even when the weight remains controlled.
        for (id, old) in &self.units {
            if old.cap_eligible
                && next.units.get(id).is_some_and(|new| !new.cap_eligible)
            {
                changes.push(Change::Release(id.clone()));
            }
        }
        for (id, new) in &next.units {
            if self.units.get(id) != Some(new) {
                changes.push(Change::Set(id.clone(), *new));
            }
        }
        Some(changes)
    }
}

fn true_fullscreen(window: &Window, outputs: &[Output]) -> bool {
    window.mapped == Fact::Yes
        && window.visible == Fact::Yes
        && window.focused == Fact::Yes
        && window.kind == WindowKind::Fullscreen
        && window.bounds.is_some_and(|bounds| {
            outputs.iter().any(|output| {
                output.powered == Fact::Yes
                    && output.bounds.is_some_and(|area| bounds.covers(area))
            })
        })
}

// Uncertain visibility/focus/mapping is conservatively at least Visible.
fn window_class(window: &Window, outputs: &[Output], opt_out: bool) -> (PriorityClass, bool) {
    let uncertain = window.mapped == Fact::Unknown
        || window.visible == Fact::Unknown
        || window.focused == Fact::Unknown;
    let class = if !opt_out && true_fullscreen(window, outputs) {
        PriorityClass::FullscreenBoost
    } else if window.mapped == Fact::Yes && window.focused == Fact::Yes {
        PriorityClass::Foreground
    } else if (window.mapped == Fact::Yes && window.visible == Fact::Yes) || uncertain {
        PriorityClass::Visible
    } else {
        PriorityClass::Background
    };
    (class, uncertain)
}

fn classify(snapshot: &WindowResourceSnapshot) -> ResourcePlan {
    let mut plan = ResourcePlan {
        session: snapshot.session.clone(),
        generation: snapshot.generation,
        fullscreen_active: false,
        units: BTreeMap::new(),
    };
    let Some(outputs) = snapshot.outputs.as_deref() else {
        return plan;
    };
    if snapshot.seat_active != Fact::Yes || snapshot.locked != Fact::No {
        return plan;
    }
    plan.fullscreen_active = snapshot.apps.iter().flat_map(|app| &app.windows)
        .any(|window| true_fullscreen(window, outputs));
    if !snapshot.enabled {
        return plan;
    }

    let mut veto = BTreeSet::new();
    for app in &snapshot.apps {
        let Some(id) = &app.unit else { continue };
        if app.excluded || app.safety == MemberSafety::Untouchable {
            veto.insert(id.clone());
            continue;
        }
        let mut class = if app.safety == MemberSafety::Critical {
            PriorityClass::Critical
        } else {
            PriorityClass::Background
        };
        let mut uncertain = false;
        for window in &app.windows {
            let (candidate, unknown) = window_class(window, outputs, app.fullscreen_opt_out);
            class = class.max(candidate);
            uncertain |= unknown;
        }
        let candidate = UnitPlan {
            class,
            cap_eligible: class == PriorityClass::Background && !uncertain,
        };
        plan.units.entry(id.clone()).and_modify(|current: &mut UnitPlan| {
            current.class = current.class.max(candidate.class);
            current.cap_eligible &= candidate.cap_eligible;
        }).or_insert(candidate);
    }
    for id in veto {
        plan.units.remove(&id);
    }
    plan
}

#[derive(Clone, Copy, Debug)]
struct Pending {
    class: PriorityClass,
    since_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decision {
    pub plan: ResourcePlan,
    pub next_deadline_ms: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObserveError {
    WrongSession,
    StaleGeneration,
    ClockWentBackwards,
}

pub struct Policy {
    session: SessionId,
    demotion_ms: u64,
    last_generation: Option<u64>,
    last_time_ms: Option<u64>,
    powered_outputs: BTreeSet<OutputId>,
    current: BTreeMap<UnitId, UnitPlan>,
    pending: BTreeMap<UnitId, Pending>,
}

impl Policy {
    pub fn new(session: SessionId, demotion_ms: u64) -> Self {
        Self {
            session,
            demotion_ms,
            last_generation: None,
            last_time_ms: None,
            powered_outputs: BTreeSet::new(),
            current: BTreeMap::new(),
            pending: BTreeMap::new(),
        }
    }

    pub fn observe(
        &mut self,
        snapshot: &WindowResourceSnapshot,
        now_ms: u64,
    ) -> Result<Decision, ObserveError> {
        if snapshot.session != self.session {
            return Err(ObserveError::WrongSession);
        }
        if self.last_generation.is_some_and(|last| snapshot.generation <= last) {
            return Err(ObserveError::StaleGeneration);
        }
        if self.last_time_ms.is_some_and(|last| now_ms < last) {
            return Err(ObserveError::ClockWentBackwards);
        }
        self.last_generation = Some(snapshot.generation);
        self.last_time_ms = Some(now_ms);
        let mut desired = classify(snapshot);
        let powered: BTreeSet<_> = snapshot.outputs.as_ref().into_iter().flatten()
            .filter(|output| output.powered == Fact::Yes)
            .map(|output| output.id.clone())
            .collect();
        if !self.powered_outputs.is_subset(&powered) {
            desired.units.clear();
        }
        self.powered_outputs = powered;
        self.current.retain(|id, _| desired.units.contains_key(id));
        self.pending.retain(|id, _| desired.units.contains_key(id));
        let mut deadline: Option<u64> = None;

        for (id, target) in &mut desired.units {
            let Some(old) = self.current.get(id).copied() else {
                self.pending.remove(id);
                continue;
            };
            if target.class >= old.class {
                self.pending.remove(id);
                continue;
            }
            let pending = self.pending.entry(id.clone()).or_insert(Pending {
                class: target.class,
                since_ms: now_ms,
            });
            if pending.class != target.class {
                *pending = Pending { class: target.class, since_ms: now_ms };
            }
            let due = pending.since_ms.saturating_add(self.demotion_ms);
            if now_ms >= due {
                self.pending.remove(id);
            } else {
                deadline = Some(deadline.map_or(due, |previous| previous.min(due)));
                target.class = old.class;
                // Never preserve a cap while waiting to lower a weight.
                target.cap_eligible = false;
            }
        }
        self.current = desired.units.clone();
        Ok(Decision { plan: desired, next_deadline_ms: deadline })
    }
}
```

`cap_eligible` is deliberately false while a demotion is pending, and for all
non-background classes. Empty windows are background only when the producer
has positively completed the unit membership and window inventory. A producer
that cannot associate an unknown member with a specific unit must mark every
possibly affected unit untouchable, or withhold the entire snapshot. The same
principle applies to unknown or ambiguous exclusion matches.
