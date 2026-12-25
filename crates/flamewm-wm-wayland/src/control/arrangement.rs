//! Revertible output arrangement on the Wayland compositor. The shared display service validates a
//! `SetArrangement`, then keeps the placement it replaced until Settings confirms, or the 15 s
//! deadline reverts it. This module moves the live outputs and remembers that previous placement.

use std::sync::{Mutex, MutexGuard, PoisonError};

use flamewm_api::display::OutputPlacement;

use super::*;

/// Layout origin of each driven connector, in `layout_outputs` order.
type Origins = Vec<(String, (i32, i32))>;

/// The one arrangement waiting for Settings to keep or revert it.
struct Pending {
    transaction: TransactionId,
    before: Origins,
}

/// Compositor-side owner of the pending arrangement. Commands run on the compositor thread only, so
/// the lock is never contended; it is a `static` because `apply_command` has no other owner to hang it on.
static PENDING: Mutex<Option<Pending>> = Mutex::new(None);

fn pending() -> MutexGuard<'static, Option<Pending>> {
    PENDING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Applies a `SetArrangement`. A still-pending earlier arrangement is reverted first, so the
/// remembered "before" is always the placement the user had.
pub(super) fn set(state: &mut State, transaction: TransactionId, placements: &[OutputPlacement]) {
    let mut slot = pending();
    if let Some(stale) = slot.take() {
        move_outputs(state, &stale.before);
    }
    let Some(targets) = match_targets(&state.layout_outputs, placements) else {
        flamewm_api::diag_eprintln!(
            "flamewm-wayland: arrangement {} does not name the connected outputs; not applied",
            transaction.0
        );
        return;
    };
    let rects: Vec<_> = targets
        .iter()
        .map(|(name, (x, y))| {
            let size = state.output_rect_on(name);
            crate::model::Rect::new(*x, *y, size.w, size.h)
        })
        .collect();
    if !crate::output_layout::valid_arrangement(&rects) {
        flamewm_api::diag_eprintln!(
            "flamewm-wayland: arrangement {} overlaps or separates screens; not applied",
            transaction.0
        );
        return;
    }
    let before = origins(state);
    move_outputs(state, &targets);
    *slot = Some(Pending {
        transaction,
        before,
    });
}

/// Makes the arrangement of `transaction` permanent by forgetting the placement it replaced.
pub(super) fn keep(transaction: TransactionId) {
    let mut slot = pending();
    let _ = take_if(&mut slot, transaction);
}

/// Restores the placement that `transaction` replaced. A stale or unknown id changes nothing.
pub(super) fn revert(state: &mut State, transaction: TransactionId) {
    let mut slot = pending();
    if let Some(done) = take_if(&mut slot, transaction) {
        move_outputs(state, &done.before);
    }
}

/// Removes the pending arrangement only when it is `transaction`'s.
fn take_if(slot: &mut Option<Pending>, transaction: TransactionId) -> Option<Pending> {
    if slot
        .as_ref()
        .is_some_and(|pending| pending.transaction == transaction)
    {
        slot.take()
    } else {
        None
    }
}

/// Pairs each connector in `names` with its requested origin. `None` unless every name has exactly
/// one placement and the counts agree, so a partial arrangement never moves anything.
fn match_targets(names: &[String], placements: &[OutputPlacement]) -> Option<Origins> {
    if names.len() != placements.len() {
        return None;
    }
    names
        .iter()
        .map(|name| {
            let key = crate::output_layout::connector_output_key(name);
            placements
                .iter()
                .find(|placement| placement.output.as_str() == key)
                .map(|placement| (name.clone(), (placement.x, placement.y)))
        })
        .collect()
}

/// The current layout origin of every driven connector.
fn origins(state: &State) -> Origins {
    state
        .layout_outputs
        .iter()
        .map(|name| {
            let rect = state.output_rect_on(name);
            (name.clone(), (rect.x, rect.y))
        })
        .collect()
}

/// Moves each named output to its origin, then carries the windows that sit on it. A window keeps
/// its offset from its output's origin, the rule the DRM scale reflow uses.
fn move_outputs(state: &mut State, targets: &[(String, (i32, i32))]) {
    let placed: Vec<(crate::model::WindowId, String, crate::model::Rect)> = state
        .model
        .managed()
        .iter()
        .map(|window| {
            let name = state.window_output_name(window.id).to_owned();
            let old = state.output_rect_on(&name);
            (window.id, name, old)
        })
        .collect();
    // `State::output` renders at (0, 0), so the arrangement is translated to keep it there. An
    // output left of it goes negative until the next login picks the leftmost as the origin.
    let (ax, ay) = targets
        .iter()
        .find(|(name, _)| *name == state.primary_name)
        .map_or((0, 0), |(_, origin)| *origin);
    for (name, (x, y)) in targets {
        let Some(index) = state.layout_outputs.iter().position(|known| known == name) else {
            continue;
        };
        let (x, y) = (x.saturating_sub(ax), y.saturating_sub(ay));
        let origin = Some((x, y).into());
        if let Some(handle) = state.output_handles.get(index) {
            handle.change_current_state(None, None, None, origin);
        }
        if name == &state.primary_name {
            state.output.change_current_state(None, None, None, origin);
        }
        if let Some(row) = state.pointer_layout.get_mut(index) {
            *row = crate::model::Rect::new(x, y, row.w, row.h);
        }
    }
    let mut relocated = Vec::new();
    for (id, name, old) in placed {
        let new = state.output_rect_on(&name);
        if state.model.reflow_with_output(id, old, new) {
            relocated.push(id);
        }
    }
    state.refresh_window_outputs();
    state.resize_lock_surfaces();
    state.mark_layer_layout_dirty();
    state.reflow_if_work_area_changed();
    state.bump_stamp_generation();
    for id in relocated {
        let _ = state.apply_geometry(id);
    }
    state.request_full_redraw();
}

#[cfg(test)]
mod tests {
    use flamewm_api::OutputId;

    use super::*;

    fn placement(output: &str, x: i32, y: i32) -> OutputPlacement {
        OutputPlacement {
            output: OutputId::new(output),
            x,
            y,
        }
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn placements_match_connectors_by_their_output_key() {
        let layout = names(&["DP-1", "HDMI-A-1"]);
        let key_dp = crate::output_layout::connector_output_key("DP-1");
        let key_hdmi = crate::output_layout::connector_output_key("HDMI-A-1");
        let placements = [placement(&key_hdmi, 0, 0), placement(&key_dp, 1920, 0)];
        assert_eq!(
            match_targets(&layout, &placements),
            Some(vec![
                ("DP-1".to_owned(), (1920, 0)),
                ("HDMI-A-1".to_owned(), (0, 0)),
            ])
        );
    }

    #[test]
    fn a_missing_or_extra_placement_moves_nothing() {
        let layout = names(&["DP-1", "HDMI-A-1"]);
        let key_dp = crate::output_layout::connector_output_key("DP-1");
        assert_eq!(match_targets(&layout, &[placement(&key_dp, 0, 0)]), None);
        let unknown = [placement(&key_dp, 0, 0), placement("eDP-9", 1920, 0)];
        assert_eq!(match_targets(&layout, &unknown), None);
    }

    #[test]
    fn only_the_pending_transaction_can_be_taken() {
        let pending = || Pending {
            transaction: TransactionId(7),
            before: Vec::new(),
        };
        let mut slot = Some(pending());
        assert!(take_if(&mut slot, TransactionId(6)).is_none());
        assert!(
            slot.is_some(),
            "a stale id must leave the live arrangement alone"
        );
        assert!(take_if(&mut slot, TransactionId(7)).is_some());
        assert!(slot.is_none());
        assert!(take_if(&mut slot, TransactionId(7)).is_none());
    }
}
