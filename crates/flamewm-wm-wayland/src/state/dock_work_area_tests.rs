use super::*;
use flamewm_window_core::dock_reserve::{ReserveEdge, dock_extent};

const OUTPUT: Rect = Rect::new(0, 0, 1280, 800);

/// The `work_area()` pipeline with the unmanaged struts (already sanitized) and the Dock.
fn work_area(zone: Rect, struts: &[[i32; 4]], dock: Option<(ReserveEdge, i32)>) -> Rect {
    work_area_with_dock(zone, struts, dock)
}

#[test]
fn dock_strut_on_its_edge_is_not_reserved_twice() {
    // Bottom Dock at 58 px publishes its strut as [l, r, t, b] = [0, 0, 0, 58].
    let dock = Some((ReserveEdge::Bottom, dock_extent(32)));
    assert_eq!(
        work_area(OUTPUT, &[[0, 0, 0, dock_extent(32)]], dock),
        Rect::new(0, 0, 1280, 800 - dock_extent(32))
    );
}

#[test]
fn dock_strut_with_a_taskbar_reserves_the_edge_once() {
    // Taskbar 44 px and Dock strut 58 px on the same edge: max per edge gives 58, not 102.
    let struts = [[0, 0, 0, 44], [0, 0, 0, dock_extent(32)]];
    let dock = Some((ReserveEdge::Bottom, dock_extent(32)));
    assert_eq!(
        work_area(OUTPUT, &struts, dock),
        Rect::new(0, 0, 1280, 800 - dock_extent(32))
    );
}

#[test]
fn dock_stacks_above_a_bottom_taskbar() {
    let taskbar = [[0, 0, 0, 44]];
    let work = work_area(
        OUTPUT,
        &taskbar,
        Some((ReserveEdge::Bottom, dock_extent(48))),
    );
    assert_eq!(work, Rect::new(0, 0, 1280, 800 - 44 - dock_extent(48)));
}

#[test]
fn dock_alone_cuts_only_its_edge() {
    let work = work_area(OUTPUT, &[], Some((ReserveEdge::Left, dock_extent(48))));
    assert_eq!(
        work,
        Rect::new(dock_extent(48), 0, 1280 - dock_extent(48), 800)
    );
}

#[test]
fn hidden_dock_and_no_taskbar_leave_the_output_whole() {
    assert_eq!(work_area(OUTPUT, &[], None), OUTPUT);
}

#[test]
fn taskbar_on_each_edge_cuts_only_its_own_side() {
    assert_eq!(
        work_area(OUTPUT, &[[0, 0, 44, 0]], None),
        Rect::new(0, 44, 1280, 756),
        "top"
    );
    assert_eq!(
        work_area(OUTPUT, &[[0, 0, 0, 44]], None),
        Rect::new(0, 0, 1280, 756),
        "bottom"
    );
    assert_eq!(
        work_area(OUTPUT, &[[72, 0, 0, 0]], None),
        Rect::new(72, 0, 1208, 800),
        "left"
    );
    assert_eq!(
        work_area(OUTPUT, &[[0, 72, 0, 0]], None),
        Rect::new(0, 0, 1208, 800),
        "right"
    );
}

#[test]
fn fullscreen_reflows_above_a_taskbar_that_appears_later() {
    // Fullscreen starts on the bare output, then a bottom taskbar reserves its strip.
    let mut model = WindowModel::new(1);
    model.configure(false, 0);
    model.add(1, Rect::new(80, 80, 600, 400), 0);
    model.set_fullscreen(1, OUTPUT, true);
    assert_eq!(model.get(1).unwrap().rect, OUTPUT);

    let work = work_area(OUTPUT, &[[0, 0, 0, 44]], None);
    assert_eq!(
        refit_model_placements(&mut model, OUTPUT, work, |_| true),
        vec![1]
    );
    // Fullscreen covers the whole output: a taskbar appearing later does not shrink the game.
    assert_eq!(model.get(1).unwrap().rect, OUTPUT);
    assert_eq!(model.get(1).unwrap().mode, Mode::Fullscreen);
}

/// `KWin`'s `Workspace::rearrange` keeps one client area per screen and reports only the
/// screens whose area changed. A panel on output B must reflow B alone, not output A.
#[test]
fn strut_on_the_secondary_output_reflows_only_that_output() {
    let primary = Rect::new(0, 0, 1280, 800);
    let secondary = Rect::new(1280, 0, 1920, 1080);
    let secondary_with_panel = Rect::new(1280, 0, 1920, 1036);
    let previous = [("A".to_owned(), primary), ("B".to_owned(), secondary)];
    let current = [
        ("A".to_owned(), primary),
        ("B".to_owned(), secondary_with_panel),
    ];
    assert_eq!(
        changed_work_areas(&previous, &current),
        vec![("B".to_owned(), secondary, secondary_with_panel)]
    );
}
