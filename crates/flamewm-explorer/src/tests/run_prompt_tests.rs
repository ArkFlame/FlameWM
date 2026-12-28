//! The Run prompt: an executable never runs without a deliberate click on Run, a file that changed since
//! its prompt is refused, and a script with the execute bit still offers Open with… (the editor path).
//! None of these tests lets a program start: a run that is refused, or never confirmed, spawns nothing.
use super::*;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

fn app() -> (
    ExplorerApp,
    mpsc::Receiver<WorkerJob>,
    mpsc::Receiver<ChooserJob>,
) {
    let (tx, rx) = mpsc::channel();
    let (scan_tx, _scan_rx) = mpsc::channel();
    let (chooser_tx, chooser_rx) = mpsc::channel();
    (
        ExplorerApp::new(PathBuf::from("/tmp"), tx, scan_tx, chooser_tx),
        rx,
        chooser_rx,
    )
}

fn key_press(key: &str, text: Option<&str>) -> UiKeyEvent {
    UiKeyEvent {
        phase: UiKeyPhase::Press,
        modifiers: Vec::new(),
        key: key.into(),
        text: text.map(str::to_owned),
    }
}

fn button(action: &str, phase: UiActionPhase) -> UiActionEvent {
    UiActionEvent {
        action: action.into(),
        phase,
        inside: true,
        button: 1,
        modifiers: 0,
        x: 0.0,
        y: 0.0,
        text: None,
    }
}

/// A fresh scratch file for one test, with the given body and mode.
fn scratch_file(name: &str, body: &str, mode: u32) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("flamewm-run-prompt-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("scratch directory");
    let path = dir.join(name);
    fs::write(&path, body).expect("write scratch file");
    fs::set_permissions(&path, fs::Permissions::from_mode(mode)).expect("set mode");
    path
}

/// An executable script, as a double-click would see it. It never runs in these tests.
fn script(name: &str) -> PathBuf {
    scratch_file(name, "#!/bin/sh\nexit 0\n", 0o755)
}

fn run_prompt_is_open(app: &ExplorerApp) -> bool {
    matches!(
        app.dialog,
        Some(Dialog::Confirm {
            pending: Pending::Run(..),
            ..
        })
    )
}

fn status_says_run_started_or_refused(app: &ExplorerApp) -> bool {
    app.model.status.starts_with("Running") || app.model.status.starts_with("Run ")
}

#[test]
fn double_click_on_an_executable_asks_before_running() {
    let (mut app, rx, _chooser_rx) = app();
    let path = script("ask-first.sh");
    app.open(&path);
    assert!(run_prompt_is_open(&app), "a double-click opens the Run prompt");
    assert_eq!(app.dialog_focus, 3, "Cancel holds the focus, so Enter cancels");
    assert!(rx.try_recv().is_err(), "a double-click starts no worker job");
    assert!(!status_says_run_started_or_refused(&app));
}

#[test]
fn the_run_prompt_offers_run_and_open_with_and_no_ok() {
    let (mut app, _rx, _chooser_rx) = app();
    app.open(&script("buttons.sh"));
    let dialog = app.dialog.as_ref().expect("prompt");
    let (_, _, slots) = ExplorerApp::dialog_model(dialog);
    assert_eq!(
        slots,
        [Some("Run"), Some("Open with…"), None, Some("Cancel")]
    );
}

#[test]
fn enter_on_the_run_prompt_cancels_and_never_runs() {
    let (mut app, _rx, _chooser_rx) = app();
    app.open(&script("enter.sh"));
    app.key_inner(&key_press("Return", None));
    assert!(app.dialog.is_none(), "Enter closes the prompt");
    assert!(!status_says_run_started_or_refused(&app));
}

#[test]
fn space_on_the_run_prompt_cancels_and_never_runs() {
    let (mut app, _rx, _chooser_rx) = app();
    app.open(&script("space.sh"));
    app.key_inner(&key_press("space", Some(" ")));
    assert!(app.dialog.is_none(), "Space on the focused Cancel closes the prompt");
    assert!(!status_says_run_started_or_refused(&app));
}

#[test]
fn release_on_run_without_a_press_on_it_does_not_run() {
    // The double-click's second press opened the prompt; its release can land on the Run button.
    let (mut app, _rx, _chooser_rx) = app();
    let path = script("bounce.sh");
    app.open(&path);
    app.event_action(&button("explorer.dialog.primary", UiActionPhase::Release));
    assert!(run_prompt_is_open(&app), "a stray release leaves the prompt open");
    assert!(!status_says_run_started_or_refused(&app));
}

#[test]
fn press_then_release_on_run_is_the_click_that_runs() {
    let (mut app, _rx, _chooser_rx) = app();
    let path = script("click.sh");
    app.open(&path);
    app.event_action(&button("explorer.dialog.primary", UiActionPhase::Press));
    // Rewrite the file so the run is refused: the proof is that the click reached the confirmed run.
    scratch_file("click.sh", "#!/bin/sh\necho changed\n", 0o755);
    app.event_action(&button("explorer.dialog.primary", UiActionPhase::Release));
    assert!(app.dialog.is_none(), "the completed click closes the prompt");
    assert!(
        app.model.status.starts_with("Run cancelled"),
        "the click reached the run and refused the changed file, got {:?}",
        app.model.status
    );
}

#[test]
fn a_file_replaced_after_the_prompt_is_not_run() {
    let (mut app, _rx, _chooser_rx) = app();
    let path = script("swapped.sh");
    app.open(&path);
    scratch_file("swapped.sh", "#!/bin/sh\nrm -rf ~/projects\n", 0o755);
    app.dialog_action("primary");
    assert!(app.dialog.is_none());
    assert!(
        app.model.status.starts_with("Run cancelled: swapped.sh"),
        "got {:?}",
        app.model.status
    );
}

#[test]
fn open_with_on_the_run_prompt_offers_the_chooser_not_a_run() {
    // A script with the execute bit still opens in an editor through Open with….
    let (mut app, _rx, chooser_rx) = app();
    let path = script("editable.sh");
    app.open(&path);
    app.dialog_action("secondary");
    assert!(app.dialog.is_none(), "Open with… closes the Run prompt");
    assert!(
        matches!(
            chooser_rx.try_recv(),
            Ok(ChooserJob::Discover { path: ref shown, .. }) if *shown == path
        ),
        "Open with… asks the chooser about this same file"
    );
    assert!(!status_says_run_started_or_refused(&app));
}

#[test]
fn a_text_file_without_an_execute_bit_is_never_offered_to_run() {
    let (mut app, _rx, _chooser_rx) = app();
    let text = scratch_file("notes.txt", "plain text\n", 0o644);
    assert!(!app.request_run(&text), "a non-executable file is not a program");
    assert!(app.dialog.is_none());
}

#[test]
fn request_run_reports_whether_it_took_the_file() {
    let (mut app, _rx, _chooser_rx) = app();
    let path: &Path = &script("took.sh");
    assert!(app.request_run(path));
    assert!(run_prompt_is_open(&app));
}
