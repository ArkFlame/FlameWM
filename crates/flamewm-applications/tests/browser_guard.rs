//! Exercise browser guard argument forwarding without opening a browser or wallet.
use std::process::Command;

fn guard() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_flamewm-browser-guard"));
    command.env_clear().env("PATH", "/nonexistent");
    command
}

#[test]
fn unknown_backend_does_not_launch_an_unidentified_wrapper() {
    let output = guard()
        .args(["auto", "--", "/usr/bin/echo", "fixture"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("encryption backend"));
}

#[test]
fn explicit_backend_is_forwarded_without_duplicating_the_switch() {
    let output = guard()
        .env("FLAMEWM_BRAVE_PASSWORD_STORE", "kwallet6")
        .args(["auto", "--", "/usr/bin/echo", "fixture"])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "--password-store=kwallet6 fixture"
    );

    let output = guard()
        .env("FLAMEWM_BRAVE_PASSWORD_STORE", "kwallet5")
        .args([
            "auto",
            "--",
            "/usr/bin/echo",
            "--password-store=kwallet6",
            "fixture",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "--password-store=kwallet6 fixture"
    );
}
