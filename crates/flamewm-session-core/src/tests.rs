use super::*;

#[test]
fn only_the_refusal_code_is_a_pre_lock_refusal() {
    assert!(lock_exit_refused(Some(78)));
    assert!(!lock_exit_refused(Some(1)));
    assert!(!lock_exit_refused(Some(0)));
    assert!(!lock_exit_refused(None));
}

#[test]
fn kwallet_version_prefers_kde6_unless_explicitly_overridden() {
    let empty = BTreeMap::new();
    assert_eq!(resolve_kwallet_version(&empty, false, false), None);
    assert_eq!(resolve_kwallet_version(&empty, true, false), Some("5"));
    assert_eq!(resolve_kwallet_version(&empty, false, true), Some("6"));
    assert_eq!(resolve_kwallet_version(&empty, true, true), Some("6"));
    let explicit = BTreeMap::from([
        ("KDE_SESSION_VERSION".into(), "5".into()),
        ("XDG_CURRENT_DESKTOP".into(), "KDE".into()),
    ]);
    assert_eq!(resolve_kwallet_version(&explicit, true, true), Some("5"));
    let stale = BTreeMap::from([
        ("KDE_SESSION_VERSION".into(), "5".into()),
        ("XDG_CURRENT_DESKTOP".into(), "FlameWM".into()),
    ]);
    assert_eq!(resolve_kwallet_version(&stale, true, true), Some("6"));
    // The retired Brave variable is ignored: only installed daemons and Plasma identity count.
    let retired = BTreeMap::from([(
        "FLAMEWM_BRAVE_PASSWORD_STORE".into(),
        "gnome-libsecret".into(),
    )]);
    assert_eq!(resolve_kwallet_version(&retired, true, false), Some("5"));
}

#[test]
fn keyring_prefers_kwallet_and_follows_installed_generation() {
    let empty = BTreeMap::new();
    assert_eq!(
        select_keyring(&empty, false, true, true),
        Keyring::KWallet("6")
    );
    assert_eq!(
        select_keyring(&empty, true, false, true),
        Keyring::KWallet("5")
    );
    assert_eq!(
        select_keyring(&empty, true, true, false),
        Keyring::KWallet("6")
    );
}

#[test]
fn keyring_falls_back_to_gnome_or_absent() {
    let empty = BTreeMap::new();
    assert_eq!(
        select_keyring(&empty, false, false, true),
        Keyring::GnomeKeyring
    );
    assert_eq!(select_keyring(&empty, false, false, false), Keyring::Absent);
}

#[test]
fn gnome_keyring_start_environment_accepts_only_validated_assignments() {
    assert_eq!(
        parse_gnome_keyring_environment(
            "GNOME_KEYRING_CONTROL=/run/user/1000/keyring\nGPG_AGENT_INFO=/run/user/1000/keyring/gpg:0:1\nSSH_AUTH_SOCK=/run/user/1000/keyring/ssh\nSSH_AGENT_PID=1234\n"
        ),
        Some(BTreeMap::from([
            (
                "GNOME_KEYRING_CONTROL".to_owned(),
                "/run/user/1000/keyring".to_owned()
            ),
            (
                "GPG_AGENT_INFO".to_owned(),
                "/run/user/1000/keyring/gpg:0:1".to_owned()
            ),
            (
                "SSH_AUTH_SOCK".to_owned(),
                "/run/user/1000/keyring/ssh".to_owned()
            ),
            ("SSH_AGENT_PID".to_owned(), "1234".to_owned())
        ]))
    );

    for malformed in [
        "not-an-assignment",
        "LD_PRELOAD=/tmp/untrusted",
        "SSH_AUTH_SOCK=relative/socket",
        "GPG_AGENT_INFO=relative/gpg:123:1",
        "GPG_AGENT_INFO=/run/user/1000/keyring/gpg:pid:1",
        "SSH_AGENT_PID=0",
        "SSH_AGENT_PID=-1",
        "SSH_AGENT_PID=+1234",
        "SSH_AGENT_PID=12x",
        "SSH_AGENT_PID=4294967296",
        "SSH_AUTH_SOCK=/tmp/socket\nSSH_AUTH_SOCK=/tmp/other",
        "SSH_AUTH_SOCK=/tmp/socket\0suffix",
    ] {
        assert_eq!(parse_gnome_keyring_environment(malformed), None);
    }
}

#[test]
fn kwallet_service_alias_does_not_count_as_a_five_install() {
    // Real Plasma 6 service file.
    let alias = "[D-BUS Service]\nName=org.kde.kwalletd5\nExec=/usr/bin/kwalletd6\n";
    assert!(service_text_runs(alias, "kwalletd6"));
    assert!(!service_text_runs(alias, "kwalletd5"));
    let real5 = "[D-BUS Service]\nName=org.kde.kwalletd5\nExec=/usr/bin/kwalletd5\n";
    assert!(service_text_runs(real5, "kwalletd5"));
    assert!(!service_text_runs(real5, "kwalletd6"));
}

#[test]
fn generic_session_environment_does_not_inherit_kde_session_identity() {
    let paths = default_paths_from_home("/usr/bin", "/home/test");
    let env = BTreeMap::from([
        ("KDE_FULL_SESSION".to_owned(), "true".to_owned()),
        ("KDE_SESSION_VERSION".to_owned(), "7".to_owned()),
        ("KDE_SESSION_UID".to_owned(), "1000".to_owned()),
        ("XDG_CURRENT_DESKTOP".to_owned(), "KDE".to_owned()),
    ]);
    let plan = build_launch_plan(&paths, &[], &env);
    let session = &plan.processes[0].environment;
    assert_eq!(
        session.get("XDG_CURRENT_DESKTOP").map(String::as_str),
        Some("FlameWM")
    );
    for key in ["KDE_FULL_SESSION", "KDE_SESSION_VERSION", "KDE_SESSION_UID"] {
        assert!(!session.contains_key(key), "generic session contains {key}");
    }
}

#[test]
fn launch_plan_contains_only_flamewm_owned_processes() {
    let paths = default_paths_from_home("/usr/bin", "/home/test");
    let plan = build_launch_plan(&paths, &[], &BTreeMap::new());
    assert_eq!(plan.processes.len(), 3);
    assert_eq!(plan.processes[0].role, SessionRole::WindowManager);
    assert_eq!(plan.processes[0].program, paths.flamewm_binary());
    assert_eq!(plan.processes[1].role, SessionRole::Desktop);
    assert_eq!(plan.processes[1].program, paths.desktop_binary());
    assert_eq!(plan.processes[1].arguments, Vec::<String>::new());
    assert!(plan.processes[1].required);
    assert_eq!(plan.processes[2].role, SessionRole::Shell);
    assert_eq!(plan.processes[2].program, paths.shell_binary());
    assert_eq!(plan.processes[2].arguments, Vec::<String>::new());
    assert!(plan.processes[2].required);
}

#[test]
fn config_directory_override_cannot_be_injected_through_passthrough() {
    let paths = default_paths_from_home("/usr/bin", "/home/test");
    let passthrough = vec!["--replace".to_owned(), "--config-dir=/tmp/evil".to_owned()];
    let plan = build_launch_plan(&paths, &passthrough, &BTreeMap::new());
    assert_eq!(plan.processes[0].arguments, vec!["--replace"]);
}

#[test]
fn bundled_cursor_authority_defaults_and_overrides() {
    let root = cursor_test_root("launch-plan");
    let mut paths = default_paths_from_home("/usr/bin", "/home/test");
    paths.data_root = root.clone();
    let system_data = cursor_test_root("isolated-data");
    let cursor_path = format!(
        "{}:/home/test/.local/share/icons:{}/icons",
        root.join("icons").display(),
        system_data.display()
    );
    let existing = BTreeMap::from([(
        "XDG_DATA_DIRS".to_owned(),
        system_data.display().to_string(),
    )]);
    let plan = build_launch_plan(&paths, &[], &existing);
    let environment = &plan.processes[0].environment;
    assert_eq!(
        environment.get("XCURSOR_THEME").map(String::as_str),
        Some(CURSOR_THEME_ID)
    );
    assert_eq!(
        environment.get("XCURSOR_SIZE").map(String::as_str),
        Some(CURSOR_SIZE)
    );
    assert_eq!(
        environment.get("XCURSOR_PATH").map(String::as_str),
        Some(cursor_path.as_str())
    );
    // No host inherit: an existing XCURSOR_PATH is ignored.
    let mut existing = existing.clone();
    existing.insert("XCURSOR_PATH".to_owned(), "/tmp/host".to_owned());
    let plan = build_launch_plan(&paths, &[], &existing);
    assert_eq!(
        plan.processes[0]
            .environment
            .get("XCURSOR_PATH")
            .map(String::as_str),
        Some(cursor_path.as_str())
    );
    let system = cursor_test_root("system-icons");
    install_cursor_theme(&system.join("icons"), "AptCursor");
    let existing = BTreeMap::from([
        ("XDG_DATA_DIRS".to_owned(), system.display().to_string()),
        ("XCURSOR_THEME".to_owned(), "AptCursor".to_owned()),
    ]);
    let plan = build_launch_plan(&paths, &[], &existing);
    let environment = &plan.processes[0].environment;
    assert_eq!(
        environment.get("XCURSOR_THEME").map(String::as_str),
        Some("AptCursor")
    );
    assert!(environment["XCURSOR_PATH"].contains(&system.join("icons").display().to_string()));
    let _ = std::fs::remove_dir_all(&system);
    // FLAMEWM_CURSOR_* explicit overrides win.
    let mut existing = BTreeMap::new();
    existing.insert("FLAMEWM_CURSOR_THEME".to_owned(), "Custom".to_owned());
    existing.insert("FLAMEWM_CURSOR_SIZE".to_owned(), "32".to_owned());
    existing.insert(
        "FLAMEWM_CURSOR_PATH".to_owned(),
        "/tmp/stage/icons".to_owned(),
    );
    let plan = build_launch_plan(&paths, &[], &existing);
    let environment = &plan.processes[0].environment;
    // "Custom" is not installed under the stage root: falls back to the bundled theme.
    assert_eq!(
        environment.get("XCURSOR_THEME").map(String::as_str),
        Some(CURSOR_THEME_ID)
    );
    assert_eq!(
        environment.get("XCURSOR_SIZE").map(String::as_str),
        Some("32")
    );
    assert_eq!(
        environment.get("XCURSOR_PATH").map(String::as_str),
        Some("/tmp/stage/icons")
    );
    let _ = std::fs::remove_dir_all(&system_data);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn cursor_theme_core_and_library_fallback_are_explicit() {
    let paths = default_paths_from_home("/usr/bin", "/home/test");
    let plan = build_launch_plan_with_cursor_library_path(
        &paths,
        &[],
        &BTreeMap::new(),
        Some("/usr/share/icons:/usr/share/pixmaps"),
    );
    let environment = &plan.processes[0].environment;
    assert_eq!(
        environment.get("XCURSOR_THEME_CORE").map(String::as_str),
        Some("1")
    );
    let cursor_path = environment.get("XCURSOR_PATH").expect("cursor search path");
    assert!(cursor_path.contains("/usr/share/icons"));
    assert!(cursor_path.ends_with("/usr/share/pixmaps"));
}

#[test]
fn appearance_overlay_marks_identity_without_toolkit_defaults() {
    let overlay = appearance_environment(AppearanceMode::Dark);
    assert_eq!(
        overlay.get("FLAMEWM_APPEARANCE").map(String::as_str),
        Some("dark")
    );
    assert_eq!(
        overlay.get("FLAMEWM_DARK_MODE").map(String::as_str),
        Some("1")
    );
    // No generic toolkit defaults even when themes are installed.
    assert!(!overlay.contains_key("GTK_THEME"));
    assert!(!overlay.contains_key("QT_STYLE_OVERRIDE"));
    // Negative control: Breeze plugin present + QML absent + no explicit
    // override => no QT_STYLE_OVERRIDE exported for ordinary plans.
    let existing = BTreeMap::new();
    let paths = default_paths_from_home("/usr/bin", "/home/test");
    let plan =
        build_launch_plan_with_appearance(&paths, &[], &existing, None, AppearanceMode::Dark);
    let environment = &plan.processes[0].environment;
    assert_eq!(
        environment.get("FLAMEWM_DESKTOP").map(String::as_str),
        Some("FlameWM")
    );
    assert_eq!(
        environment.get("FLAMEWM_APPEARANCE").map(String::as_str),
        Some("dark")
    );
    assert!(!environment.contains_key("GTK_THEME"));
    assert!(!environment.contains_key("QT_STYLE_OVERRIDE"));
    // Decision (B6): the Qt channel is an owned kdeglobals reached through
    // an XDG_CONFIG_DIRS prefix. QT_QPA_PLATFORMTHEME=kde is set only when
    // the KDE platform theme plugin is installed and no value is inherited.
    // GTK_THEME and QT_STYLE_OVERRIDE stay forbidden.
    let kde_plugin = kde_platform_theme_installed(&existing);
    match environment.get("XDG_CONFIG_DIRS") {
        Some(xdg) => {
            assert!(kde_plugin, "owned kdeglobals channel needs the KDE plugin");
            assert!(xdg.starts_with(&format!("{}:", owned_appearance_root(&paths).display())));
        }
        None => assert!(!kde_plugin, "owned kdeglobals channel"),
    }
    let expected_theme = kde_plugin.then_some("kde");
    assert_eq!(
        environment.get("QT_QPA_PLATFORMTHEME").map(String::as_str),
        expected_theme
    );
    // An inherited explicit platform theme is never overlaid.
    let explicit = BTreeMap::from([("QT_QPA_PLATFORMTHEME".to_owned(), "fusion".to_owned())]);
    let plan =
        build_launch_plan_with_appearance(&paths, &[], &explicit, None, AppearanceMode::Dark);
    assert!(
        !plan.processes[0]
            .environment
            .contains_key("QT_QPA_PLATFORMTHEME")
    );
}

fn install_cursor_theme(root: &std::path::Path, name: &str) {
    let cursors = root.join(name).join("cursors");
    std::fs::create_dir_all(&cursors).expect("theme dir");
    std::fs::write(cursors.join("left_ptr"), b"Xcur").expect("pointer fixture");
}

fn cursor_test_root(name: &str) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!(
        "flamewm-cursor-resolve-{}-{name}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("test root");
    root
}

#[test]
fn cursor_theme_resolution_order_and_fallback_chain() {
    let root = cursor_test_root("chain");
    let search = root.display().to_string();
    // Nothing installed: bundled Breeze.
    assert_eq!(resolve_cursor_theme("", &search), CURSOR_THEME_ID);
    assert_eq!(resolve_cursor_theme("Missing", &search), CURSOR_THEME_ID);
    // Detect-only MacTahoe is never auto-selected, only by explicit name.
    install_cursor_theme(&root, MACTAHOE_CURSOR_THEME_ID);
    assert_eq!(resolve_cursor_theme("", &search), CURSOR_THEME_ID);
    assert_eq!(
        resolve_cursor_theme(MACTAHOE_CURSOR_THEME_ID, &search),
        MACTAHOE_CURSOR_THEME_ID
    );
    // Explicit installed theme wins.
    install_cursor_theme(&root, "Custom");
    assert_eq!(resolve_cursor_theme("Custom", &search), "Custom");
    // A directory without a cursors/ subdir is a broken theme and never selected.
    std::fs::create_dir_all(root.join("Broken")).expect("broken theme");
    assert_eq!(resolve_cursor_theme("Broken", &search), CURSOR_THEME_ID);
    // Path-like names never resolve outside the search roots.
    assert_eq!(resolve_cursor_theme("../Custom", &search), CURSOR_THEME_ID);
    let _ = std::fs::remove_dir_all(&root);
    // Fallback order without the bundled theme: breeze_cursors, then Adwaita.
    let fallback = cursor_test_root("fallback-order");
    let fallback_search = fallback.display().to_string();
    install_cursor_theme(&fallback, "Adwaita");
    install_cursor_theme(&fallback, "Oxygen_Black");
    assert_eq!(resolve_cursor_theme("", &fallback_search), "Adwaita");
    install_cursor_theme(&fallback, BREEZE_CURSOR_THEME_ID);
    assert_eq!(
        resolve_cursor_theme("", &fallback_search),
        BREEZE_CURSOR_THEME_ID
    );
    let _ = std::fs::remove_dir_all(&fallback);
}

#[test]
fn cursor_reload_decision_compares_resolved_theme_to_applied_theme() {
    let root = cursor_test_root("reload-decision");
    let search = root.display().to_string();
    install_cursor_theme(&root, "Custom");
    assert_eq!(
        cursor_theme_reload(None, "Custom", &search).as_deref(),
        Some("Custom")
    );
    assert_eq!(cursor_theme_reload(Some("Custom"), "Custom", &search), None);

    let fallback = resolve_cursor_theme("Missing", &search);
    assert_eq!(
        cursor_theme_reload(Some(&fallback), "Missing", &search),
        None
    );
    assert_eq!(
        cursor_theme_reload(Some("Other"), "Missing", &search).as_deref(),
        Some(fallback.as_str())
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn cursor_families_reject_lookalikes_and_variant_selection_is_stable() {
    assert_eq!(
        cursor_theme_family("MacTahoe-dark-cursors"),
        Some(CursorThemeFamily::MacTahoe)
    );
    assert_eq!(
        cursor_theme_family("MacTahoe_Dark"),
        Some(CursorThemeFamily::MacTahoe)
    );
    assert_eq!(
        cursor_theme_family("Oxygen_Black"),
        Some(CursorThemeFamily::Oxygen)
    );
    assert_eq!(
        cursor_theme_family("oxy-white"),
        Some(CursorThemeFamily::Oxygen)
    );
    for unknown in [
        "MacTahoeX",
        "Oxygenated",
        "oxywhatever",
        "Bibata",
        "../Oxygen",
    ] {
        assert_eq!(cursor_theme_family(unknown), None);
    }
    let root = cursor_test_root("variants");
    install_cursor_theme(&root, "Oxygen_White");
    install_cursor_theme(&root, "Oxygen_Black");
    let search = root.display().to_string();
    // Detect-only families are never auto-selected.
    assert_eq!(resolve_cursor_theme("", &search), CURSOR_THEME_ID);
    install_cursor_theme(&root, "MacTahoe_Dark");
    install_cursor_theme(&root, MACTAHOE_CURSOR_THEME_ID);
    assert_eq!(resolve_cursor_theme("", &search), CURSOR_THEME_ID);
    assert_eq!(
        resolve_cursor_theme("Oxygen_White", &search),
        "Oxygen_White"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn bundled_cursor_themes_cover_the_standard_names() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for theme in [
        repo.join("assets/cursors"),
        repo.join("assets/themes/cursors/MacTahoe-dark-cursors"),
    ] {
        for name in STANDARD_CURSOR_NAMES {
            assert!(
                theme.join("cursors").join(name).is_file(),
                "{} missing {name}",
                theme.display()
            );
        }
    }
}

#[test]
fn cursor_alias_fallback_covers_standard_names_only_through_targets() {
    let root = cursor_test_root("alias-fallback");
    let theme = root.join("AliasOnly");
    std::fs::create_dir_all(theme.join("cursors")).expect("cursors dir");
    std::fs::write(theme.join("cursors/left_ptr"), b"x").expect("left_ptr");
    assert!(
        cursor_covers(&theme, "default"),
        "default must alias left_ptr"
    );
    assert!(
        !cursor_covers(&theme, "pointer"),
        "pointer has no raw file or target"
    );
    assert!(
        !cursor_covers(&theme, "not-allowed"),
        "unmapped name must miss"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn cursor_theme_search_path_accepts_multiple_roots() {
    let first = cursor_test_root("multi-a");
    let second = cursor_test_root("multi-b");
    install_cursor_theme(&second, "Custom");
    let search = format!("{}:{}", first.display(), second.display());
    assert_eq!(resolve_cursor_theme("Custom", &search), "Custom");
    assert_eq!(
        resolve_cursor_theme("Custom", &first.display().to_string()),
        CURSOR_THEME_ID
    );
    let _ = std::fs::remove_dir_all(&first);
    let _ = std::fs::remove_dir_all(&second);
}

#[test]
fn session_env_and_resolver_agree_on_installed_bundled_theme() {
    let root = cursor_test_root("env");
    // Session search root is <data_root>/icons. Installed MacTahoe is detect-only.
    install_cursor_theme(&root.join("icons"), MACTAHOE_CURSOR_THEME_ID);
    install_cursor_theme(&root.join("icons"), CURSOR_THEME_ID);
    let paths = SessionPaths {
        bindir: "/usr/bin".into(),
        config_home: "/home/test/.config".into(),
        data_root: root.clone(),
    };
    let plan = build_launch_plan(&paths, &[], &BTreeMap::new());
    let environment = &plan.processes[0].environment;
    assert_eq!(
        environment.get("XCURSOR_THEME").map(String::as_str),
        Some(CURSOR_THEME_ID)
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn unchanged_cursor_request_skips_search_path_stats_until_revalidation() {
    let root = cursor_test_root("steady-cache");
    install_cursor_theme(&root, "Cached");
    let search = root.display().to_string();
    let cache = Mutex::new(CursorThemeCache::default());
    let at = Instant::now();

    // A steady request resolves once and records the check.
    assert_eq!(
        cursor_theme_reload_cached(&cache, Some("Cached"), "Cached", &search, at),
        None
    );

    // Removing the theme makes a real resolution fall back. Inside the window the unchanged
    // request reuses the cached decision instead of statting the search path again.
    std::fs::remove_dir_all(root.join("Cached")).expect("remove theme");
    assert_eq!(
        cursor_theme_reload_cached(
            &cache,
            Some("Cached"),
            "Cached",
            &search,
            at + Duration::from_secs(1)
        ),
        None
    );

    // Bounded revalidation eventually notices the uninstalled theme.
    let fallback = resolve_cursor_theme("Cached", &search);
    assert_ne!(fallback, "Cached");
    assert_eq!(
        cursor_theme_reload_cached(
            &cache,
            Some("Cached"),
            "Cached",
            &search,
            at + CURSOR_REVALIDATION_INTERVAL + Duration::from_secs(1)
        )
        .as_deref(),
        Some(fallback.as_str())
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn changed_cursor_request_bypasses_revalidation_cache() {
    let root = cursor_test_root("changed-request");
    install_cursor_theme(&root, "First");
    let search = root.display().to_string();
    let cache = Mutex::new(CursorThemeCache::default());
    let at = Instant::now();

    let first = cursor_theme_reload_cached(&cache, None, "First", &search, at);
    assert_eq!(first.as_deref(), Some("First"));

    // A different request is resolved at once, even inside the revalidation window.
    std::fs::remove_dir_all(root.join("First")).expect("remove first");
    install_cursor_theme(&root, "Second");
    let changed = cursor_theme_reload_cached(
        &cache,
        first.as_deref(),
        "Second",
        &search,
        at + Duration::from_millis(1),
    );
    assert_eq!(changed.as_deref(), Some("Second"));

    // An uninstalled request is never cached: its fallback is reported immediately.
    let fallback = resolve_cursor_theme("Missing", &search);
    assert_eq!(
        cursor_theme_reload_cached(
            &cache,
            changed.as_deref(),
            "Missing",
            &search,
            at + Duration::from_millis(2)
        )
        .as_deref(),
        Some(fallback.as_str())
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn uninstalled_steady_request_keeps_retrying_inside_revalidation_window() {
    let root = cursor_test_root("steady-fallback");
    let search = root.display().to_string();
    let cache = Mutex::new(CursorThemeCache::default());
    let at = Instant::now();
    let fallback = resolve_cursor_theme("Missing", &search);
    assert_ne!(fallback, "Missing");

    // applied == requested, but the request resolves to a fallback: no call may be cached
    // away, or the caller's retry on the next settings sync would be cancelled.
    for ms in [0, 1, 2] {
        assert_eq!(
            cursor_theme_reload_cached(
                &cache,
                Some("Missing"),
                "Missing",
                &search,
                at + Duration::from_millis(ms)
            )
            .as_deref(),
            Some(fallback.as_str())
        );
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn restart_policy_is_bounded() {
    let mut supervisor = ProcessSupervisorPolicy::default();
    let mut delays = Vec::new();
    for _ in 0..5 {
        if let SupervisorDecision::RestartAfter(delay) =
            supervisor.child_exited(ChildExit::ExitCode(1))
        {
            delays.push(delay);
        }
    }
    assert_eq!(delays, vec![500, 1_000, 2_000, 4_000, 8_000]);
    assert_eq!(
        supervisor.child_exited(ChildExit::ExitCode(1)),
        SupervisorDecision::GiveUp
    );
}

#[test]
fn restart_limit_is_per_window_and_healthy_runs_reset_it() {
    let start = Instant::now();
    let at = |ms: u64| start + Duration::from_millis(ms);
    let mut supervisor = ProcessSupervisorPolicy::default();
    // A crash loop inside one minute: five restarts, then give up.
    for ms in [0, 100, 200, 300, 400] {
        assert!(matches!(
            supervisor.child_exited_at(ChildExit::ExitCode(1), at(ms)),
            SupervisorDecision::RestartAfter(_)
        ));
    }
    assert_eq!(
        supervisor.child_exited_at(ChildExit::ExitCode(1), at(500)),
        SupervisorDecision::GiveUp
    );
    assert!(supervisor.gave_up());

    // Five crashes spread over an hour, each after a healthy minute, never trip the guard
    // and restart at the initial backoff.
    let mut healthy = ProcessSupervisorPolicy::default();
    for n in 0..10_u64 {
        assert_eq!(
            healthy.child_exited_at(ChildExit::ExitCode(1), at(n * 61_000)),
            SupervisorDecision::RestartAfter(500)
        );
    }
    assert!(!healthy.gave_up());
    assert_eq!(healthy.restarts(), 10);
}
