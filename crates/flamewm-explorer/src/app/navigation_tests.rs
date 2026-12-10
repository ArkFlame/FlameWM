use super::*;
use std::sync::mpsc;

fn app_at(path: &str) -> (ExplorerApp, mpsc::Receiver<WorkerJob>) {
    let (tx, _rx) = mpsc::channel();
    let (scan_tx, scan_rx) = mpsc::channel();
    let (chooser_tx, _chooser_rx) = mpsc::channel();
    (ExplorerApp::new(PathBuf::from(path), tx, scan_tx, chooser_tx), scan_rx)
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
    assert_eq!(app.target_directory(), PathBuf::from("/tmp/flamewm-nav-target"));
}

#[test]
fn blank_search_query_clears_results_and_reports_it() {
    let (mut app, _scan_rx) = app_at("/tmp");
    app.search_rows = Some(Vec::new());
    app.start_search("   ".to_string());
    assert!(app.search_rows.is_none());
    assert!(!app.search_running);
    assert_eq!(app.model.status, "Search cleared");
}

#[test]
fn open_containing_queues_a_listing_of_the_parent_folder() {
    let (mut app, _scan_rx) = app_at("/tmp");
    app.open_containing(PathBuf::from("/tmp/flamewm-nav-test/child.txt"));
    let (_, _, candidate) = app.pending_navigation.as_ref().expect("parent listing queued");
    assert_eq!(candidate.path(), Path::new("/tmp/flamewm-nav-test"));
}

#[test]
fn folder_at_rejects_non_finite_coordinates() {
    let (app, _scan_rx) = app_at("/tmp");
    assert!(app.folder_at(f32::NAN, 100.0).is_none());
    assert!(app.folder_at(100.0, f32::INFINITY).is_none());
}
