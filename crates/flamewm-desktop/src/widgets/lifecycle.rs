use super::*;

/// What a change of the window's fully-obscured state asks the widget loop to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum VisibilityEffect {
    Suspend,
    Resume,
}

/// Gate for `set_obscured`: `None` when the state did not change.
pub(super) fn visibility_effect(was_obscured: bool, obscured: bool) -> Option<VisibilityEffect> {
    match (was_obscured, obscured) {
        (false, true) => Some(VisibilityEffect::Suspend),
        (true, false) => Some(VisibilityEffect::Resume),
        _ => None,
    }
}

/// True while the desktop window is fully obscured: projection and sampling are suspended and
/// deferred until the uncover turn.
pub(crate) fn is_obscured(state: &DesktopState) -> bool {
    state.widgets.obscured
}

/// Records the X11 coverage verdict and folds it into the suspend edge.
pub(crate) fn set_covered(
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
    covered: bool,
) -> Result<(), String> {
    state.widgets.covered = covered;
    apply_suspend_sources(document, state)
}

/// Records the shell game-mode fact. The edge runs in `apply_suspend_sources` on the next turn.
pub(crate) fn set_game_mode_flag(state: &mut DesktopState, active: bool) {
    state.widgets.game_mode = active;
}

/// Suspends while covered or in game mode. `set_obscured` is an edge gate, so calling this on every
/// turn suspends once on entry and resumes once, on the turn where both sources are clear.
pub(crate) fn apply_suspend_sources(
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
) -> Result<(), String> {
    let suspended = state.widgets.covered || state.widgets.game_mode;
    set_obscured(document, state, suspended)
}

/// Applies a `VisibilityNotify` verdict. While obscured, no sampling and no document sync run and
/// the wake deadline is dropped, so the reactor does not spin on a past deadline. On uncover the
/// cached sync key is discarded: writes made while covered bypass the key, so the resume sync
/// must compare the document again. It then samples and syncs immediately.
pub(crate) fn set_obscured(
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
    obscured: bool,
) -> Result<(), String> {
    match visibility_effect(state.widgets.obscured, obscured) {
        None => Ok(()),
        Some(VisibilityEffect::Suspend) => {
            state.widgets.obscured = true;
            state.widgets.due = None;
            state.widgets.sample_due = None;
            state.widgets.uptime_due = None;
            state.widgets.wake.set(None);
            Ok(())
        }
        Some(VisibilityEffect::Resume) => {
            state.widgets.obscured = false;
            // Media was only drained while covered: reconcile and publish it before the sample.
            refresh_media(state);
            // The full sync below reads the reconciled media, so the dirty flag it set is spent;
            // leaving it set made the next poll run one more no-op sync.
            state.widgets.media_dirty = false;
            state.widgets.sync_key = None;
            // `sample` re-reads /proc/uptime for any card that shows it, so the cached uptime is
            // current before `arm` derives the next text boundary and the sync draws it.
            state.widgets.sample();
            state.widgets.arm(Instant::now());
            sync_widgets(document, state)
        }
    }
}

pub(crate) fn poll(
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
) -> Result<(), String> {
    if state.widgets.obscured {
        state.widgets.wake.set(None);
        return Ok(());
    }
    // Deadlines and a media update are the only reasons to act. Without one, skip the clock read
    // entirely: a widget-free desktop then pays nothing per event flush.
    if state.widgets.sample_due.is_none()
        && state.widgets.uptime_due.is_none()
        && state.widgets.due.is_none()
        && !state.widgets.media_dirty
    {
        return Ok(());
    }
    let now = Instant::now();
    let sampling = state.widgets.sample_due.is_some_and(|due| now >= due);
    let uptime = state.widgets.uptime_due.is_some_and(|due| now >= due);
    let ticking = state.widgets.due.is_some_and(|due| now >= due);
    let media = std::mem::take(&mut state.widgets.media_dirty);
    if !sampling && !uptime && !ticking && !media {
        return Ok(());
    }
    // `sample` refreshes uptime for an uptime-only deadline and leaves the stat cadence alone.
    if sampling || uptime {
        state.widgets.sample();
    }
    if sampling || uptime || ticking {
        state.widgets.arm(now);
    }
    sync_widgets(document, state)
}

pub(crate) fn refresh_after_change(
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
) -> Result<(), String> {
    // Covered: a sampler read would be wasted, since arm and sync both stay off until uncover,
    // and the resume path samples once itself.
    if !state.widgets.obscured {
        state.widgets.sample();
    }
    state.widgets.arm(Instant::now());
    state.widgets.persist();
    sync_widgets(document, state)
}

pub(crate) fn refresh_media(state: &mut DesktopState) {
    let obscured = state.widgets.obscured;
    let Some(provider) = state.widgets.mpris.as_mut() else {
        return;
    };
    // The bus is always drained: the fd is level-triggered and an unread fd would wake the reactor
    // on every turn. Reconcile and snapshot only feed the widgets, which are suspended while
    // obscured. Pending player changes stay coalesced in the provider until the uncover turn.
    if let Err(error) = provider.on_ready() {
        super::super::log_limit::emit(
            "media widget update failed",
            format_args!("desktop: media widget update failed: {}", error.message),
        );
    }
    if obscured {
        return;
    }
    provider.reconcile();
    let snapshot = provider.snapshot();
    state.widgets.set_media(snapshot);
}

#[cfg(test)]
mod visibility_gate_tests {
    use super::{VisibilityEffect, visibility_effect};

    #[test]
    fn gate_suspends_only_on_obscure_and_resumes_only_on_uncover() {
        assert_eq!(
            visibility_effect(false, true),
            Some(VisibilityEffect::Suspend)
        );
        assert_eq!(
            visibility_effect(true, false),
            Some(VisibilityEffect::Resume)
        );
        assert_eq!(visibility_effect(false, false), None);
        assert_eq!(visibility_effect(true, true), None);
    }
}
