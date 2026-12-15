use super::*;
use std::os::unix::fs::PermissionsExt;

fn app_at(
    dir: &Path,
) -> (
    ExplorerApp,
    mpsc::Receiver<WorkerJob>,
    mpsc::Receiver<WorkerJob>,
    mpsc::Receiver<ChooserJob>,
) {
    let (tx, rx) = mpsc::channel();
    let (scan_tx, scan_rx) = mpsc::channel();
    let (chooser_tx, chooser_rx) = mpsc::channel();
    (
        ExplorerApp::new(dir.to_path_buf(), tx, scan_tx, chooser_tx),
        rx,
        scan_rx,
        chooser_rx,
    )
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "flamewm-access-dialog-{name}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn open_then_fix_button_unlocks_the_folder_and_closes_the_popup() {
    let root = scratch("fix");
    let locked = root.join("locked");
    fs::create_dir(&locked).unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let (mut app, _rx, _scan_rx, _chooser_rx) = app_at(&root);
    // Open: a refused listing of an owned, blocked folder shows the popup with the fix first.
    app.open_access_dialog(
        &locked,
        std::io::ErrorKind::PermissionDenied,
        flamewm_explorer::access::Operation::Open,
    );
    let Some(Dialog::Access { diagnosis }) = app.dialog.as_ref() else {
        panic!("popup must open")
    };
    assert_eq!(
        diagnosis.fixes,
        vec![flamewm_explorer::access::Fix::FixPermissions]
    );
    let (title, _lines, buttons) = ExplorerApp::dialog_model(app.dialog.as_ref().unwrap());
    assert_eq!(title, "Permission denied");
    assert_eq!(buttons, [Some("Fix permissions"), None, None, Some("OK")]);
    // Fix button: the owner bits are added and the folder is entered again.
    app.dialog_action("primary");
    assert!(app.dialog.is_none());
    assert_ne!(
        fs::metadata(&locked).unwrap().permissions().mode() & 0o700,
        0
    );
    assert!(fs::read_dir(&locked).is_ok());
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn ok_button_closes_the_popup_and_changes_nothing() {
    let root = scratch("ok");
    let locked = root.join("locked");
    fs::create_dir(&locked).unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let (mut app, _rx, _scan_rx, _chooser_rx) = app_at(&root);
    app.open_access_dialog(
        &locked,
        std::io::ErrorKind::PermissionDenied,
        flamewm_explorer::access::Operation::Open,
    );
    let (_, _, buttons) = ExplorerApp::dialog_model(app.dialog.as_ref().unwrap());
    assert_eq!(buttons[3], Some("OK"));
    app.dialog_action("cancel");
    assert!(app.dialog.is_none());
    assert_eq!(
        fs::metadata(&locked).unwrap().permissions().mode() & 0o777,
        0
    );
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn completion_of_an_administrator_fix_reports_back_and_clears_busy() {
    let root = scratch("done");
    let (mut app, _rx, _scan_rx, _chooser_rx) = app_at(&root);
    app.busy = true;
    app.wake(WorkerResult::Completed(Err(
        "Take ownership failed (exit Some(126)): /x".into(),
    )));
    assert!(!app.busy);
    assert!(app.model.status.contains("Take ownership failed"));
    app.wake(WorkerResult::Completed(
        Ok("Take ownership done: /x".into()),
    ));
    assert_eq!(app.activity.as_deref(), Some("Take ownership done: /x"));
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_failed_delete_with_permission_denied_opens_the_popup_for_the_entry() {
    let root = scratch("batch");
    let (mut app, _rx, _scan_rx, _chooser_rx) = app_at(&root);
    let report = BatchReport {
        first_access_denied: Some((root.join("victim"), std::io::ErrorKind::PermissionDenied)),
        failed: 1,
        ..BatchReport::default()
    };
    app.access_from_batch(&report, "Deleted");
    let Some(Dialog::Access { diagnosis }) = app.dialog.as_ref() else {
        panic!("popup must open")
    };
    assert_eq!(diagnosis.path, root.join("victim"));
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn permission_refusal_text_from_a_real_rename_is_routed_to_the_popup() {
    let root = scratch("rename");
    let folder = root.join("ro");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("a"), b"x").unwrap();
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o500)).unwrap();
    let err = flamewm_desktop_core::file_actions::rename_entry_no_replace(
        &folder.join("a"),
        &folder.join("b"),
    )
    .expect_err("rename in a read-only folder must fail");
    assert!(
        flamewm_explorer::access::message_is_access_denied(&err.to_string()),
        "{err}"
    );
    let (mut app, _rx, _scan_rx, _chooser_rx) = app_at(&root);
    app.op_path = Some((folder.clone(), flamewm_explorer::access::Operation::Open));
    assert!(app.access_from_completed(&err.to_string()));
    assert!(matches!(app.dialog, Some(Dialog::Access { .. })));
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
    fs::remove_dir_all(&root).unwrap();
}
