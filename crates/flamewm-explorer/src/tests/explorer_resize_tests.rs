use super::*;

/// One application instance with no worker behind it: nothing here lists a directory.
fn app() -> ExplorerApp {
    let (tx, _rx) = mpsc::channel();
    let (scan_tx, _scan_rx) = mpsc::channel();
    let (chooser_tx, _chooser_rx) = mpsc::channel();
    ExplorerApp::new(PathBuf::from("/tmp"), tx, scan_tx, chooser_tx)
}

#[test]
fn a_resized_window_never_counts_a_row_the_template_cannot_paint() {
    let mut app = app();
    app.view_mode = prefs::ViewMode::Details;
    // Grow the window until the list area fits every compiled row slot at rest.
    let max = flamewm_explorer::scroll::max_window_rows();
    let fit_rows = |n: usize| list_top(false) + ROW_HEIGHT * n as f32 + STATUS_STRIP_HEIGHT;
    app.window = (1000.0, fit_rows(ROW_SLOTS));
    // Slot k paints listing row origin + k - OVERSCAN_ROWS, so the window's last row sits in slot
    // `OVERSCAN_ROWS + rows - 1` and the band below needs OVERSCAN_ROWS more slots. A taller window than
    // `max_window_rows` would leave its last rows with no node: they never paint, and hit-testing maps
    // the blank band under them to a row that is not on screen.
    assert_eq!(
        app.visible_rows(),
        max,
        "a tall window is capped at the slots left after both bands"
    );
    // The cap is the only thing the resize changes: a window that fits one row fewer keeps them.
    app.window = (1000.0, fit_rows(max - 1));
    assert_eq!(app.visible_rows(), max - 1);
}
