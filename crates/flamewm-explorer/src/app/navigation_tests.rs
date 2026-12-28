use super::*;
use super::super::super::TransferIntent;
use flamewm_explorer::ops::Verdict;
use std::path::PathBuf;
use std::sync::mpsc;

fn app_at(path: &str) -> (ExplorerApp, mpsc::Receiver<WorkerJob>) {
    let (tx, _rx) = mpsc::channel();
    let (scan_tx, scan_rx) = mpsc::channel();
    let (chooser_tx, _chooser_rx) = mpsc::channel();
    (
        ExplorerApp::new(PathBuf::from(path), tx, scan_tx, chooser_tx),
        scan_rx,
    )
}

#[test]
fn refuse_if_busy_reports_only_while_an_operation_runs() {
    let (mut app, _scan_rx) = app_at("/tmp");
    assert!(!app.refuse_if_busy());
    assert_ne!(app.model.status, "File operation already in progress");

    app.busy = true;
    assert!(app.refuse_if_busy());
    assert_eq!(app.model.status, "File operation already in progress");
}

#[test]
fn target_directory_is_the_current_folder_without_an_entry_context() {
    let (app, _scan_rx) = app_at("/tmp/flamewm-nav-target");
    assert!(!app.context_on_entry);
    assert_eq!(
        app.target_directory(),
        PathBuf::from("/tmp/flamewm-nav-target")
    );
}

#[test]
fn blank_search_query_clears_results_and_reports_it() {
    let (mut app, _scan_rx) = app_at("/tmp");
    app.model.tab_mut().set_search_rows(Some(Vec::new()));
    app.start_search("   ".to_string());
    assert!(app.model.tab().search_rows().is_none());
    assert!(!app.search_running);
    assert_eq!(app.model.status, "Search cleared");
}

#[test]
fn open_containing_queues_a_listing_of_the_parent_folder() {
    let (mut app, _scan_rx) = app_at("/tmp");
    app.open_containing(PathBuf::from("/tmp/flamewm-nav-test/child.txt"));
    let (_, _, candidate) = app
        .pending_navigation
        .as_ref()
        .expect("parent listing queued");
    assert_eq!(candidate.path(), Path::new("/tmp/flamewm-nav-test"));
}

#[test]
fn folder_at_rejects_non_finite_coordinates() {
    let (app, _scan_rx) = app_at("/tmp");
    assert!(app.folder_at(f32::NAN, 100.0).is_none());
    assert!(app.folder_at(100.0, f32::INFINITY).is_none());
}

#[test]
fn transfer_checked_while_busy_cancels_with_status_and_opens_nothing() {
    let (mut app, _scan_rx) = app_at("/tmp");
    app.model.status = "Checking existing names…".into();
    app.busy = true;
    app.wake(WorkerResult::TransferChecked {
        sources: vec![PathBuf::from("/tmp/flamewm-nav-src")],
        directory: PathBuf::from("/tmp/flamewm-nav-dst"),
        move_it: false,
        count: 0,
    });
    assert_eq!(
        app.model.status,
        "Transfer cancelled: another operation started first"
    );
    assert!(app.dialog.is_none());
    assert!(app.deferred_transfer.is_none());
}

#[test]
fn a_paste_while_busy_is_deferred_and_the_latest_one_wins() {
    let (mut app, _scan_rx) = app_at("/tmp");
    app.busy = true;
    app.start_transfer_to(
        vec![PathBuf::from("/tmp/first")],
        PathBuf::from("/tmp/dst"),
        false,
    );
    app.start_transfer_to(
        vec![PathBuf::from("/tmp/second")],
        PathBuf::from("/tmp/dst"),
        true,
    );
    assert_eq!(
        app.deferred_transfer,
        Some((
            vec![PathBuf::from("/tmp/second")],
            PathBuf::from("/tmp/dst"),
            true
        ))
    );
    // Still held while busy: replay waits for the operation to finish.
    app.resume_deferred_transfer();
    assert!(app.deferred_transfer.is_some());
}

#[test]
fn finish_validated_while_busy_drops_the_stale_verdict() {
    let (mut app, _scan_rx) = app_at("/tmp");
    app.busy = true;
    app.finish_validated(
        TransferIntent::Duplicate,
        PathBuf::from("/tmp/flamewm-nav-dst"),
        Verdict::Run(vec![PathBuf::from("/tmp/flamewm-nav-src")]),
    );
    assert_eq!(app.model.status, "Transfer cancelled: another operation started first");
    assert!(app.dialog.is_none());
    assert!(app.deferred_transfer.is_none());
}

#[test]
fn finish_validated_no_op_and_refusal_set_only_their_status() {
    let (mut app, _scan_rx) = app_at("/tmp");
    app.finish_validated(
        TransferIntent::Drop { force_copy: true },
        PathBuf::from("/tmp/flamewm-nav-dst"),
        Verdict::NoOp,
    );
    assert_eq!(app.model.status, "Drop cancelled (nothing to copy)");
    app.finish_validated(
        TransferIntent::Paste { move_it: true },
        PathBuf::from("/tmp/flamewm-nav-dst"),
        Verdict::Refuse("Destination is read-only"),
    );
    assert_eq!(app.model.status, "Destination is read-only");
    assert!(app.dialog.is_none());
    assert!(!app.busy);
}
