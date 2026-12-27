//! A snapped tile never drops below the client's declared minimum, on every reflow path.
use super::*;

const FLOATING: Rect = Rect::new(120, 130, 640, 420);
/// Smaller work area used to force a reflow: a half of it is narrower than the 600 px minimum.
const SMALL: Rect = Rect::new(0, 0, 800, 600);

#[test]
fn snapped_tile_keeps_the_client_minimum_through_every_reflow() {
    let mut model = WindowModel::new(1);
    model.configure(true, 0);
    model.add(1, FLOATING, 0);
    // RightHalf of WORK is 500 wide; the 600 px minimum grows it toward the work area's start so
    // it stays flush with the right edge.
    model.snap_to(1, SnapTarget::RightHalf, WORK, FLOATING, (600, 0));
    assert_eq!(model.get(1).unwrap().frame(), Rect::new(400, 0, 600, 700));

    // Output shrinks: the canonical half is 400 wide, so the reflow must grow it again.
    model.refit_output(1, SMALL);
    let window = model.get(1).unwrap();
    assert_eq!(window.frame(), Rect::new(200, 0, 600, 600), "refit");
    assert_eq!(
        window.snap_frame.width, 600,
        "seam source matches the client"
    );

    // Titlebar band off, then the client takes its own frame: the client keeps the minimum.
    model.configure(false, 0);
    assert_eq!(model.get(1).unwrap().rect.w, 600, "configure");
    assert!(model.set_client_side(1, true));
    assert_eq!(model.get(1).unwrap().rect.w, 600, "client-side decoration");

    // Maximize, reflow the saved snapped placement, then leave: the restore holds the minimum too.
    assert!(model.set_client_side(1, false));
    model.toggle_maximize(1, WORK);
    model.refit_output(1, SMALL);
    model.toggle_maximize(1, SMALL);
    let window = model.get(1).unwrap();
    assert_eq!(window.mode, Mode::Snapped(SnapTarget::RightHalf));
    assert_eq!(window.rect.w, 600, "maximize restore");
}

#[test]
fn set_client_min_grows_a_snapped_tile_and_leaves_floating_windows_alone() {
    let mut model = WindowModel::new(1);
    model.configure(true, 0);
    model.add(1, FLOATING, 0);
    model.add(2, FLOATING, 0);
    model.snap_to(1, SnapTarget::LeftHalf, WORK, FLOATING, (0, 0));
    assert_eq!(model.get(1).unwrap().frame().w, 500);

    assert!(model.set_client_min(1, (600, 0)));
    assert_eq!(model.get(1).unwrap().frame(), Rect::new(0, 0, 600, 700));
    assert_eq!(model.get(1).unwrap().client_min, (600, 0));
    assert!(
        !model.set_client_min(1, (600, 0)),
        "an unchanged minimum is a no-op"
    );

    assert!(
        model.set_client_min(2, (600, 0)),
        "the minimum is recorded on a floating window too"
    );
    assert_eq!(
        model.get(2).unwrap().rect,
        FLOATING,
        "floating keeps its rect"
    );
}
