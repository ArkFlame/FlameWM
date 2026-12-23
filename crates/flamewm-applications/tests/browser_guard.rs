//! Exercise browser guard argument forwarding without opening a browser or wallet.
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

fn guard() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_flamewm-browser-guard"));
    command.env_clear().env("PATH", "/nonexistent");
    command
}

fn fixture_root(name: &str) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!(
        "flamewm-browser-guard-{name}-{}-{}",
        std::process::id(),
        flamewm_api::clock::unix_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    root
}

fn browser_fixture(root: &std::path::Path, name: &str) -> std::path::PathBuf {
    let executable = root.join(name);
    std::fs::write(&executable, "#!/bin/sh\nprintf '%s\\n' \"$@\"\n").unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755)).unwrap();
    executable
}

#[test]
fn unknown_backend_launches_an_unidentified_wrapper() {
    let output = guard()
        .args(["auto", "--", "/usr/bin/echo", "fixture"])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, b"fixture\n");
}

#[test]
fn brave_existing_unknown_profile_and_legacy_overlays_always_launch() {
    let root = fixture_root("brave-existing");
    let profile = root.join("profile");
    std::fs::create_dir(&profile).unwrap();
    std::fs::write(profile.join("Local State"), b"{}\n").unwrap();
    let browser = browser_fixture(&root, "brave-browser");
    let profile_arg = format!("--user-data-dir={}", profile.display());
    for version in ["auto", "unknown", "brave-native", "6"] {
        let output = guard()
            .args([
                version,
                "--",
                browser.to_str().unwrap(),
                &profile_arg,
                "fixture",
            ])
            .output()
            .unwrap();
        assert!(output.status.success(), "{version}: {output:?}");
        assert_eq!(
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .collect::<Vec<_>>(),
            vec![profile_arg.as_str(), "fixture"]
        );
    }
    let output = guard()
        .args([
            "unknown",
            "--preserve-desktop",
            "--",
            browser.to_str().unwrap(),
            "--password-store=kwallet",
            "fixture",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, b"--password-store=kwallet\nfixture\n");
    assert_eq!(std::fs::read(profile.join("Local State")).unwrap(), b"{}\n");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn brave_wrappers_receive_scoped_plasma_environment_without_forcing_a_store() {
    let root = fixture_root("wrapper");
    let wrapper = root.join("brave-cdp");
    std::fs::write(
        &wrapper,
        "#!/bin/sh\nprintf '%s\\n' \"${XDG_CURRENT_DESKTOP-unset}\" \"${KDE_SESSION_VERSION-unset}\" \"$@\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (wallet5, wallet6) = flamewm_session_core::installed_kwallet_generations();
    let expected = if wallet6 {
        "KDE\n6\n"
    } else if wallet5 {
        "KDE\n5\n"
    } else {
        "FlameWM\nunset\n"
    };
    for version in ["auto", "brave-native"] {
        let output = guard()
            .env("XDG_CURRENT_DESKTOP", "FlameWM")
            .args([version, "--", wrapper.to_str().unwrap(), "fixture"])
            .output()
            .unwrap();
        assert!(output.status.success());
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            format!("{expected}fixture\n")
        );
    }
    let output = guard()
        .env("XDG_CURRENT_DESKTOP", "FlameWM")
        .args([
            "brave-native",
            "--",
            wrapper.to_str().unwrap(),
            "--password-store=basic",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "FlameWM\nunset\n--password-store=basic\n"
    );
    std::fs::remove_dir_all(root).unwrap();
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

#[test]
fn unidentified_non_brave_existing_profile_still_launches() {
    let root = fixture_root("unknown");
    let profile = root.join("profile");
    std::fs::create_dir(&profile).unwrap();
    let browser = browser_fixture(&root, "google-chrome");
    let output = guard()
        .args([
            "auto",
            "--",
            browser.to_str().unwrap(),
            &format!("--user-data-dir={}", profile.display()),
            "fixture",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("fixture"));
    assert!(!stdout.contains("--password-store"));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn recorded_non_brave_backend_is_preserved_and_explicit_switch_wins() {
    let root = fixture_root("saved");
    let profile = root.join("profile");
    std::fs::create_dir(&profile).unwrap();
    std::fs::write(
        profile.join("Local State"),
        br#"{"os_crypt":{"freedesktop_secret":{"backend":"gnome-libsecret"}}}"#,
    )
    .unwrap();
    let browser = browser_fixture(&root, "vivaldi-stable");
    let output = guard()
        .args([
            "auto",
            "--",
            browser.to_str().unwrap(),
            &format!("--user-data-dir={}", profile.display()),
            "fixture",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    let profile_arg = format!("--user-data-dir={}", profile.display());
    assert_eq!(
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .collect::<Vec<_>>(),
        vec![
            "--password-store=gnome-libsecret",
            profile_arg.as_str(),
            "fixture",
        ]
    );

    let output = guard()
        .args([
            "auto",
            "--",
            browser.to_str().unwrap(),
            "--password-store=basic",
            &format!("--user-data-dir={}", profile.display()),
            "fixture",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout.matches("--password-store=").count(), 1);
    assert!(stdout.contains("--password-store=basic"));
    std::fs::remove_dir_all(root).unwrap();
}
