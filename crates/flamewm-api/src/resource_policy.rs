//! Pure resource priority policy over authoritative session snapshots.

use std::collections::{BTreeMap, BTreeSet};

/// Maximum number of apps, windows, or outputs accepted in one snapshot.
pub const MAX_SNAPSHOT_ITEMS: usize = 4096;
/// Maximum byte length of an identity component.
pub const MAX_IDENTITY_BYTES: usize = 4096;

/// Identifies one session epoch.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct SessionId(pub String);

/// Identifies a verified resource unit and its reuse generation.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct UnitId {
    /// Resource manager identity.
    pub manager: String,
    /// Manager-specific unit name.
    pub unit: String,
    /// Verified cgroup identity.
    pub cgroup_identity: String,
    /// Generation distinguishing unit reuse.
    pub generation: u64,
}

/// Identifies an output.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct OutputId(pub String);

/// A positively known or unknown boolean fact.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fact {
    /// The fact is true.
    Yes,
    /// The fact is false.
    No,
    /// The fact is not known.
    Unknown,
}

/// Authoritative fullscreen classification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowKind {
    /// The window is truly fullscreen.
    Fullscreen,
    /// The window is not fullscreen.
    Other,
    /// The window state is unknown.
    Unknown,
}

/// A rectangle in authoritative logical coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    /// Horizontal origin.
    pub x: i32,
    /// Vertical origin.
    pub y: i32,
    /// Width in logical units.
    pub width: u32,
    /// Height in logical units.
    pub height: u32,
}

impl Rect {
    /// Whether `self` contains every point of the non-empty rectangle `other`.
    #[must_use]
    pub fn covers(self, other: Self) -> bool {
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

/// Output power and geometry facts.
#[derive(Clone, Debug)]
pub struct Output {
    /// Stable output identity.
    pub id: OutputId,
    /// Whether the output is powered.
    pub powered: Fact,
    /// Output bounds when known.
    pub bounds: Option<Rect>,
}

/// Window facts supplied by the authoritative window manager.
#[derive(Clone, Debug)]
pub struct Window {
    /// Whether the window is mapped.
    pub mapped: Fact,
    /// Whether the window is actually visible.
    pub visible: Fact,
    /// Whether the window has focus.
    pub focused: Fact,
    /// Authoritative fullscreen state.
    pub kind: WindowKind,
    /// Window bounds when known.
    pub bounds: Option<Rect>,
}

/// Safety classification for all members represented by an app.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemberSafety {
    /// Membership is verified and eligible for control.
    Eligible,
    /// A positively identified protected member is present.
    Critical,
    /// Identity, membership, or scope is unsafe or unknown.
    Untouchable,
}

/// App facts associated with a verified resource unit when available.
#[derive(Clone, Debug)]
pub struct App {
    /// Verified identity, or none if identity or scope is unproven.
    pub unit: Option<UnitId>,
    /// Safety of the represented membership.
    pub safety: MemberSafety,
    /// Whether the unit is excluded from control.
    pub excluded: bool,
    /// Whether the user listed the app in game-mode exclusions. Only this flag keeps its
    /// fullscreen window out of the WM verdict; control exclusion (`excluded`) does not.
    pub game_mode_excluded: bool,
    /// Whether fullscreen boost is disabled for this app.
    pub fullscreen_opt_out: bool,
    /// Complete window inventory for this app.
    pub windows: Vec<Window>,
}

/// Complete resource policy facts for one session generation.
#[derive(Clone, Debug)]
pub struct WindowResourceSnapshot {
    /// Session epoch identity.
    pub session: SessionId,
    /// Strictly increasing generation within the epoch.
    pub generation: u64,
    /// Whether resource control is enabled.
    pub enabled: bool,
    /// Whether the session seat is active.
    pub seat_active: Fact,
    /// Whether the session is locked.
    pub locked: Fact,
    /// Complete output inventory, or none when unknown.
    pub outputs: Option<Vec<Output>>,
    /// Complete app and resource membership inventory.
    pub apps: Vec<App>,
}

/// Priority classes in strongest-class-wins order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PriorityClass {
    /// Hidden or windowless eligible workload.
    Background,
    /// Visible or conservatively uncertain workload.
    Visible,
    /// Focused workload.
    Foreground,
    /// Focused true fullscreen workload.
    FullscreenBoost,
    /// Positively identified protected workload.
    Critical,
}

impl PriorityClass {
    /// Returns the desired relative resource weight.
    #[must_use]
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

/// CPU weights the scheduler writes per class. `Critical` is not tunable: a profile changes how
/// strongly the other classes are favoured but never demotes a protected workload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClassWeights {
    /// Weight of a focused true fullscreen workload.
    pub fullscreen: u16,
    /// Weight of a focused workload.
    pub foreground: u16,
    /// Weight of a visible or conservatively uncertain workload.
    pub visible: u16,
    /// Weight of a hidden or windowless workload.
    pub background: u16,
}

impl ClassWeights {
    /// The built-in weights; the Balanced profile and the default settings use them.
    pub const BALANCED: Self = Self {
        fullscreen: PriorityClass::FullscreenBoost.weight(),
        foreground: PriorityClass::Foreground.weight(),
        visible: PriorityClass::Visible.weight(),
        background: PriorityClass::Background.weight(),
    };

    /// The weight written for `class`.
    #[must_use]
    pub const fn weight(self, class: PriorityClass) -> u16 {
        match class {
            PriorityClass::Background => self.background,
            PriorityClass::Visible => self.visible,
            PriorityClass::Foreground => self.foreground,
            PriorityClass::FullscreenBoost => self.fullscreen,
            PriorityClass::Critical => class.weight(),
        }
    }
}

/// Desired class and preliminary quota eligibility for one unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnitPlan {
    /// Desired weight class.
    pub class: PriorityClass,
    /// Whether the current facts permit further quota eligibility checks.
    pub cap_eligible: bool,
}

/// Desired resource state and immediate fullscreen projection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourcePlan {
    /// Session epoch identity.
    pub session: SessionId,
    /// Snapshot generation.
    pub generation: u64,
    /// Whether a focused true fullscreen window covers a powered output.
    pub fullscreen_active: bool,
    /// Desired state of each controllable unit.
    pub units: BTreeMap<UnitId, UnitPlan>,
}

/// A requested release or desired unit state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// Restore the unit's previously leased properties.
    Release(UnitId),
    /// Set the unit's desired state.
    Set(UnitId, UnitPlan),
}

impl ResourcePlan {
    /// Diffs acknowledged state against a newer plan within the same session.
    #[must_use]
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
        for (id, old) in &self.units {
            if old.cap_eligible && next.units.get(id).is_some_and(|new| !new.cap_eligible) {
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
                output.powered == Fact::Yes && output.bounds.is_some_and(|area| bounds.covers(area))
            })
        })
}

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
    // An app listed in gameModeExclusions is never game mode, so it cannot drive the verdict.
    plan.fullscreen_active = snapshot
        .apps
        .iter()
        .filter(|app| !app.game_mode_excluded)
        .flat_map(|app| &app.windows)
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
        plan.units
            .entry(id.clone())
            .and_modify(|current: &mut UnitPlan| {
                current.class = current.class.max(candidate.class);
                current.cap_eligible &= candidate.cap_eligible;
            })
            .or_insert(candidate);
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

/// Policy decision and the next shared demotion deadline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decision {
    /// Desired plan for this observation.
    pub plan: ResourcePlan,
    /// Earliest deadline requiring a fresh snapshot, in monotonic milliseconds.
    pub next_deadline_ms: Option<u64>,
}

/// Reasons an observation is rejected without changing policy state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObserveError {
    /// The snapshot belongs to another session.
    WrongSession,
    /// The generation is not strictly newer.
    StaleGeneration,
    /// The monotonic timestamp moved backwards.
    ClockWentBackwards,
    /// The snapshot or one of its identities exceeds the policy bounds.
    SnapshotTooLarge,
}

/// Stateful demotion debounce for one session epoch.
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
    /// Creates a policy for one session and demotion delay in milliseconds.
    #[must_use]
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

    /// Observes a complete fresh snapshot at a monotonic timestamp.
    pub fn observe(
        &mut self,
        snapshot: &WindowResourceSnapshot,
        now_ms: u64,
    ) -> Result<Decision, ObserveError> {
        if snapshot.session != self.session {
            return Err(ObserveError::WrongSession);
        }
        if self
            .last_generation
            .is_some_and(|last| snapshot.generation <= last)
        {
            return Err(ObserveError::StaleGeneration);
        }
        if self.last_time_ms.is_some_and(|last| now_ms < last) {
            return Err(ObserveError::ClockWentBackwards);
        }
        let mut windows = 0usize;
        if snapshot.session.0.len() > MAX_IDENTITY_BYTES
            || snapshot.apps.len() > MAX_SNAPSHOT_ITEMS
            || snapshot.outputs.as_ref().is_some_and(|outputs| {
                outputs.len() > MAX_SNAPSHOT_ITEMS
                    || outputs
                        .iter()
                        .any(|output| output.id.0.len() > MAX_IDENTITY_BYTES)
            })
            || snapshot.apps.iter().any(|app| {
                windows = windows.saturating_add(app.windows.len());
                windows > MAX_SNAPSHOT_ITEMS
                    || app.unit.as_ref().is_some_and(|id| {
                        id.manager.len() > MAX_IDENTITY_BYTES
                            || id.unit.len() > MAX_IDENTITY_BYTES
                            || id.cgroup_identity.len() > MAX_IDENTITY_BYTES
                    })
            })
        {
            return Err(ObserveError::SnapshotTooLarge);
        }
        self.last_generation = Some(snapshot.generation);
        self.last_time_ms = Some(now_ms);
        let mut desired = classify(snapshot);
        let powered: BTreeSet<_> = snapshot
            .outputs
            .as_ref()
            .into_iter()
            .flatten()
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
                *pending = Pending {
                    class: target.class,
                    since_ms: now_ms,
                };
            }
            if now_ms - pending.since_ms >= self.demotion_ms {
                self.pending.remove(id);
            } else {
                if let Some(due) = pending.since_ms.checked_add(self.demotion_ms) {
                    deadline = Some(deadline.map_or(due, |previous| previous.min(due)));
                }
                target.class = old.class;
                target.cap_eligible &= target.class == PriorityClass::Background;
            }
        }
        self.current = desired.units.clone();
        Ok(Decision {
            plan: desired,
            next_deadline_ms: deadline,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn full_bounds() -> Option<Rect> {
        Some(Rect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        })
    }

    fn fullscreen_window() -> Window {
        Window {
            mapped: Fact::Yes,
            visible: Fact::Yes,
            focused: Fact::Yes,
            kind: WindowKind::Fullscreen,
            bounds: full_bounds(),
        }
    }

    fn app(game_mode_excluded: bool) -> App {
        App {
            unit: None,
            safety: MemberSafety::Eligible,
            excluded: false,
            game_mode_excluded,
            fullscreen_opt_out: false,
            windows: vec![fullscreen_window()],
        }
    }

    fn protected_app() -> App {
        App {
            unit: None,
            safety: MemberSafety::Untouchable,
            excluded: true,
            game_mode_excluded: false,
            fullscreen_opt_out: false,
            windows: vec![fullscreen_window()],
        }
    }

    fn snapshot(apps: Vec<App>) -> WindowResourceSnapshot {
        WindowResourceSnapshot {
            session: SessionId("session".into()),
            generation: 1,
            enabled: true,
            seat_active: Fact::Yes,
            locked: Fact::No,
            outputs: Some(vec![Output {
                id: OutputId("output".into()),
                powered: Fact::Yes,
                bounds: full_bounds(),
            }]),
            apps,
        }
    }

    #[test]
    fn excluded_app_fullscreen_is_not_the_wm_verdict() {
        assert!(classify(&snapshot(vec![app(false)])).fullscreen_active);
        assert!(!classify(&snapshot(vec![app(true)])).fullscreen_active);
        // A non-excluded fullscreen app keeps the verdict set beside an excluded one.
        assert!(classify(&snapshot(vec![app(true), app(false)])).fullscreen_active);
    }

    #[test]
    fn control_protected_fullscreen_app_still_drives_the_wm_verdict() {
        // A protected id is vetoed from control but is not a user game-mode exclusion (#307).
        let plan = classify(&snapshot(vec![protected_app()]));
        assert!(plan.fullscreen_active);
        assert!(plan.units.is_empty());
    }
}
