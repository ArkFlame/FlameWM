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
    // Grow the window until the list area fits every compiled row slot at rest.
    let list_h = ROW_HEIGHT * ROW_SLOTS as f32;
    app.window = (1000.0, list_top(false) + list_h + STATUS_STRIP_HEIGHT);
    let rows = app.visible_rows();
    // Slot k paints window row k-1 (`row_slot_index`), so the last visible row sits in slot `rows`.
    // Counting ROW_SLOTS rows leaves that row with no node: it never paints, and hit-testing maps
    // the blank band under it to a row that is not on screen.
    assert!(
        rows < ROW_SLOTS,
        "visible_rows {rows} has no template slot for its last row"
    );
    // The cap is the only thing the resize changes: a window that fits ROW_SLOTS-1 rows keeps them.
    app.window.1 -= ROW_HEIGHT;
    assert_eq!(app.visible_rows(), ROW_SLOTS - 1);
}
