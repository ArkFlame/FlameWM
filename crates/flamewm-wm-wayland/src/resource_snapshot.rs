//! Builds authoritative resource snapshots from borrowed compositor facts.

use flamewm_api::resource_mailbox::Mailbox;
use flamewm_api::resource_policy::{
    App, Fact, MAX_IDENTITY_BYTES, MAX_SNAPSHOT_ITEMS, MemberSafety, Output, OutputId, Rect,
    SessionId, UnitId, Window, WindowKind, WindowResourceSnapshot,
};

/// Borrowed session facts supplied by the compositor.
#[derive(Clone, Copy, Debug)]
pub struct SessionView<'a> {
    /// Session epoch identity.
    pub id: &'a str,
    /// Whether resource control is enabled.
    pub enabled: bool,
    /// Whether the session seat is active.
    pub seat_active: Fact,
    /// Whether the session is locked.
    pub locked: Fact,
}

/// Borrowed output facts supplied by the compositor.
#[derive(Clone, Copy, Debug)]
pub struct OutputView<'a> {
    /// Output identity.
    pub name: &'a str,
    /// Whether the output is powered.
    pub powered: Fact,
    /// Global logical bounds when proven.
    pub bounds: Option<Rect>,
}

/// Borrowed window facts supplied by the compositor.
#[derive(Clone, Copy, Debug)]
pub struct WindowView {
    /// Whether the window is mapped.
    pub mapped: Fact,
    /// Whether the window's workspace is shown and it is not minimized.
    pub workspace_visible: Fact,
    /// Whether another window covers this window.
    pub occluded: Fact,
    /// Whether the window has keyboard focus.
    pub focused: Fact,
    /// Authoritative fullscreen state.
    pub fullscreen: WindowKind,
    /// Committed logical geometry when proven.
    pub bounds: Option<Rect>,
    /// Index into the outputs slice of the output holding the window.
    pub output: Option<usize>,
}

/// Borrowed verified resource unit identity.
#[derive(Clone, Copy, Debug)]
pub struct UnitView<'a> {
    /// Resource manager identity.
    pub manager: &'a str,
    /// Manager-specific unit name.
    pub unit: &'a str,
    /// Verified cgroup identity.
    pub cgroup_identity: &'a str,
    /// Unit reuse generation.
    pub generation: u64,
}

/// Borrowed app membership facts with its complete window inventory.
#[derive(Clone, Copy, Debug)]
pub struct AppView<'a> {
    /// Verified unit identity, or none when unproven.
    pub unit: Option<UnitView<'a>>,
    /// Safety of the represented membership.
    pub safety: MemberSafety,
    /// Whether the unit is excluded from control.
    pub excluded: bool,
    /// Whether the user listed the app in game-mode exclusions.
    pub game_mode_excluded: bool,
    /// Whether fullscreen boost is disabled for this app.
    pub fullscreen_opt_out: bool,
    /// Complete window inventory for this app.
    pub windows: &'a [WindowView],
}

/// Reasons a complete snapshot cannot be produced.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapshotError {
    /// A session or output identity is empty or exceeds the identity bound.
    InvalidIdentity,
    /// Outputs, apps or windows exceed the snapshot bound.
    TooManyItems,
    /// The generation counter cannot advance.
    GenerationExhausted,
}

/// Builds snapshots with monotonic generations and posts only changed ones.
#[derive(Debug, Default)]
pub struct ResourceSnapshotBuilder {
    /// Highest generation issued by this builder.
    issued: u64,
    /// Most recently built snapshot, used for change detection.
    last: Option<WindowResourceSnapshot>,
    /// Generation of the most recently posted snapshot.
    emitted: Option<u64>,
}

impl ResourceSnapshotBuilder {
    /// Creates a builder that has issued no generation.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Builds a complete snapshot; the generation advances only when facts change.
    ///
    /// # Errors
    ///
    /// `InvalidIdentity` for an empty or oversize session/output name, `TooManyItems` past the
    /// snapshot bound, and `GenerationExhausted` when the generation counter is spent.
    pub fn build(
        &mut self,
        session: SessionView<'_>,
        outputs: Option<&[OutputView<'_>]>,
        apps: &[AppView<'_>],
    ) -> Result<WindowResourceSnapshot, SnapshotError> {
        let window_count = apps.iter().fold(0_usize, |count, app| {
            count.saturating_add(app.windows.len())
        });
        if apps.len() > MAX_SNAPSHOT_ITEMS
            || window_count > MAX_SNAPSHOT_ITEMS
            || outputs.is_some_and(|views| views.len() > MAX_SNAPSHOT_ITEMS)
        {
            return Err(SnapshotError::TooManyItems);
        }
        let views = outputs.unwrap_or_default();
        let mut snapshot = WindowResourceSnapshot {
            session: SessionId(identity(session.id).ok_or(SnapshotError::InvalidIdentity)?),
            generation: 0,
            enabled: session.enabled,
            seat_active: session.seat_active,
            locked: session.locked,
            outputs: outputs
                .map(|list| list.iter().map(output_facts).collect::<Result<Vec<_>, _>>())
                .transpose()?,
            apps: apps.iter().map(|app| app_facts(app, views)).collect(),
        };
        // The loop calls this on every turn, most of them with unchanged facts. Only a change pays
        // for the stored copy; an unchanged turn keeps `last` as it is (it already matches).
        let unchanged_generation = self
            .last
            .as_ref()
            .filter(|previous| same_facts(previous, &snapshot))
            .map(|previous| previous.generation);
        snapshot.generation = match unchanged_generation {
            Some(generation) => generation,
            None => {
                let next = self
                    .issued
                    .checked_add(1)
                    .ok_or(SnapshotError::GenerationExhausted)?;
                self.issued = next;
                next
            }
        };
        if unchanged_generation.is_none() {
            // Store after the generation is set, so `last` carries the issued generation.
            self.last = Some(snapshot.clone());
        }
        Ok(snapshot)
    }

    /// Posts the snapshot as the latest value unless a newer or equal generation was posted.
    #[must_use]
    pub fn emit<U>(
        &mut self,
        snapshot: WindowResourceSnapshot,
        mailbox: &Mailbox<WindowResourceSnapshot, U>,
    ) -> bool {
        if self
            .emitted
            .is_some_and(|posted| snapshot.generation <= posted)
        {
            return false;
        }
        self.emitted = Some(snapshot.generation);
        mailbox.post_latest(snapshot);
        true
    }
}

fn identity(value: &str) -> Option<String> {
    (!value.is_empty() && value.len() <= MAX_IDENTITY_BYTES).then(|| value.to_owned())
}

fn output_facts(view: &OutputView<'_>) -> Result<Output, SnapshotError> {
    Ok(Output {
        id: OutputId(identity(view.name).ok_or(SnapshotError::InvalidIdentity)?),
        powered: view.powered,
        bounds: view.bounds,
    })
}

fn unit_facts(view: UnitView<'_>) -> Option<UnitId> {
    Some(UnitId {
        manager: identity(view.manager)?,
        unit: identity(view.unit)?,
        cgroup_identity: identity(view.cgroup_identity)?,
        generation: view.generation,
    })
}

fn app_facts(app: &AppView<'_>, outputs: &[OutputView<'_>]) -> App {
    let unit = app.unit.and_then(unit_facts);
    let safety = if unit.is_none() && app.safety == MemberSafety::Eligible {
        MemberSafety::Untouchable
    } else {
        app.safety
    };
    App {
        unit,
        safety,
        excluded: app.excluded,
        game_mode_excluded: app.game_mode_excluded,
        fullscreen_opt_out: app.fullscreen_opt_out,
        windows: app
            .windows
            .iter()
            .map(|window| window_facts(window, outputs))
            .collect(),
    }
}

fn window_facts(view: &WindowView, outputs: &[OutputView<'_>]) -> Window {
    let area = view
        .output
        .and_then(|index| outputs.get(index))
        .and_then(|output| output.bounds);
    let kind = match (view.fullscreen, view.bounds, area) {
        (WindowKind::Fullscreen, Some(bounds), Some(area)) if bounds.covers(area) => {
            WindowKind::Fullscreen
        }
        (WindowKind::Fullscreen, Some(_), Some(_)) => WindowKind::Other,
        (WindowKind::Fullscreen, _, _) => WindowKind::Unknown,
        (kind, _, _) => kind,
    };
    let visible = match (view.workspace_visible, view.occluded) {
        (Fact::No, _) | (_, Fact::Yes) => Fact::No,
        (Fact::Yes, Fact::No) => Fact::Yes,
        _ => Fact::Unknown,
    };
    Window {
        mapped: view.mapped,
        visible,
        focused: view.focused,
        kind,
        bounds: view.bounds,
    }
}

/// Compares every field except the generation.
fn same_facts(a: &WindowResourceSnapshot, b: &WindowResourceSnapshot) -> bool {
    a.session == b.session
        && a.enabled == b.enabled
        && a.seat_active == b.seat_active
        && a.locked == b.locked
        && same_outputs(a.outputs.as_deref(), b.outputs.as_deref())
        && a.apps.len() == b.apps.len()
        && a.apps.iter().zip(&b.apps).all(|(x, y)| same_app(x, y))
}

fn same_outputs(a: Option<&[Output]>, b: Option<&[Output]>) -> bool {
    match (a, b) {
        (Some(x), Some(y)) => {
            x.len() == y.len()
                && x.iter()
                    .zip(y)
                    .all(|(p, q)| p.id == q.id && p.powered == q.powered && p.bounds == q.bounds)
        }
        (None, None) => true,
        _ => false,
    }
}

fn same_app(a: &App, b: &App) -> bool {
    a.unit == b.unit
        && a.safety == b.safety
        && a.excluded == b.excluded
        && a.game_mode_excluded == b.game_mode_excluded
        && a.fullscreen_opt_out == b.fullscreen_opt_out
        && a.windows.len() == b.windows.len()
        && a.windows.iter().zip(&b.windows).all(|(p, q)| {
            p.mapped == q.mapped
                && p.visible == q.visible
                && p.focused == q.focused
                && p.kind == q.kind
                && p.bounds == q.bounds
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(locked: Fact) -> SessionView<'static> {
        SessionView {
            id: "session-1",
            enabled: true,
            seat_active: Fact::Yes,
            locked,
        }
    }

    #[test]
    fn generation_holds_while_facts_hold_and_advances_on_change() {
        let mut builder = ResourceSnapshotBuilder::new();
        let first = builder.build(session(Fact::No), None, &[]).unwrap();
        let again = builder.build(session(Fact::No), None, &[]).unwrap();
        assert_eq!(first.generation, again.generation);

        let changed = builder.build(session(Fact::Yes), None, &[]).unwrap();
        assert!(changed.generation > again.generation);

        // Reverting to the earlier facts is a change against `last`, so it advances again.
        let back = builder.build(session(Fact::No), None, &[]).unwrap();
        assert!(back.generation > changed.generation);
    }
}
