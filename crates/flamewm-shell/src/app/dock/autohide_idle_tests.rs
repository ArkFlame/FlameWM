use flamewm_shell_core::autohide::{AutoHide, PointerSurface};
use std::time::{Duration, Instant};

#[test]
fn leaving_a_slot_inside_the_bar_keeps_the_dock_held() {
    let bar = super::dock::Rect {
        x: 10.0,
        y: 5.0,
        w: 100.0,
        h: 40.0,
    };
    assert!(super::pointer_in_dock_bar(false, 60.0, 20.0, bar));
    assert!(super::pointer_in_dock_bar(true, 5.0, 20.0, bar));
    assert!(!super::pointer_in_dock_bar(false, 110.0, 20.0, bar));
    assert!(!super::pointer_in_dock_bar(false, 60.0, 45.0, bar));
}

#[test]
fn fast_slot_crossings_never_render_a_label() {
    let start = Instant::now();
    let mut delay = super::DockLabelDelay::default();
    delay.change_slot(Some(0), start);
    assert!(!delay.poll(start + Duration::from_millis(100)));
    delay.change_slot(Some(1), start + Duration::from_millis(100));
    assert!(!delay.poll(start + super::LABEL_HOVER_DELAY));
    assert!(delay.poll(start + Duration::from_millis(100) + super::LABEL_HOVER_DELAY));
    assert!(!delay.poll(start + Duration::from_secs(2)));
    delay.change_slot(Some(2), start + Duration::from_secs(2));
    delay.change_slot(None, start + Duration::from_secs(2));
    assert!(!delay.poll(start + Duration::from_secs(3)));
}

/// A repeated hold state must leave the model equal, so `dock_pointer` does not mark the
/// auto-hide dock dirty and the sync stays idle on every motion inside the bar.
#[test]
fn repeated_pointer_hold_leaves_the_model_unchanged() {
    let t0 = Instant::now();
    let mut model = AutoHide::new(true, t0);
    model.set_pointer(PointerSurface::Dock, true, t0);
    let before = model;
    model.set_pointer(PointerSurface::Dock, true, t0 + Duration::from_millis(5));
    assert!(
        model == before,
        "a repeated inside hold must not change the model"
    );
}

/// A real hold transition (enter, then leave) changes the model, so the dock rebuilds and
/// applies the new hide deadline.
#[test]
fn hold_transitions_change_the_model() {
    let t0 = Instant::now();
    let mut model = AutoHide::new(true, t0);
    let entered = model;
    model.set_pointer(PointerSurface::Reveal, true, t0);
    assert!(
        model != entered,
        "entering the reveal strip must change the model"
    );
    let held = model;
    model.set_pointer(PointerSurface::Reveal, false, t0 + Duration::from_millis(5));
    assert!(
        model != held,
        "leaving the reveal strip must change the model"
    );
}

#[test]
fn repeated_hold_on_same_surface_is_not_a_change() {
    let t0 = Instant::now();
    let mut model = AutoHide::new(true, t0);
    model.set_pointer(PointerSurface::Dock, true, t0);
    let before = Some(model);
    model.set_pointer(PointerSurface::Dock, true, t0 + Duration::from_millis(5));
    assert!(!super::pointer_state_changed(
        Some((PointerSurface::Dock, true)),
        PointerSurface::Dock,
        true,
        before,
        Some(model),
    ));
}

#[test]
fn first_hover_with_no_previous_state_is_a_change() {
    let t0 = Instant::now();
    let model = AutoHide::new(true, t0);
    assert!(super::pointer_state_changed(
        None,
        PointerSurface::Dock,
        true,
        Some(model),
        Some(model),
    ));
}

#[test]
fn enter_and_leave_edges_are_changes_even_without_a_model() {
    // Auto-hide off: no model, so only the surface and inside state can show the edge.
    assert!(super::pointer_state_changed(
        Some((PointerSurface::Dock, false)),
        PointerSurface::Dock,
        true,
        None,
        None,
    ));
    assert!(super::pointer_state_changed(
        Some((PointerSurface::Dock, true)),
        PointerSurface::Dock,
        false,
        None,
        None,
    ));
}

#[test]
fn switching_surface_while_inside_is_a_change() {
    assert!(super::pointer_state_changed(
        Some((PointerSurface::Dock, true)),
        PointerSurface::Reveal,
        true,
        None,
        None,
    ));
}

#[test]
fn model_move_with_same_pointer_state_is_a_change() {
    let t0 = Instant::now();
    let before = AutoHide::new(true, t0);
    let mut after = before;
    after.set_pinned_open(true, t0);
    assert!(super::pointer_state_changed(
        Some((PointerSurface::Dock, true)),
        PointerSurface::Dock,
        true,
        Some(before),
        Some(after),
    ));
}
