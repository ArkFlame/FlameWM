use super::*;

#[test]
fn lock_for_update_creates_private_sibling_and_base_falls_back_when_absent() {
    let dir = std::env::temp_dir().join(format!("flamewm-lock-test-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let target = dir.join("entry.desktop");
    let guard = lock_for_update(&target).unwrap();
    let meta = fs::metadata(dir.join("entry.desktop.lock")).unwrap();
    assert_eq!(
        std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o777,
        0o600
    );
    drop(guard);
    assert_eq!(locked_base_text(&target, "fallback").unwrap(), "fallback");
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn isolated_home_runtime_round_trip() {
    let Some(home) = std::env::var_os("FLAMEWM_XDG_TEST_HOME").map(PathBuf::from) else {
        return;
    };
    assert!(home.is_absolute());
    assert!(home.starts_with(std::env::temp_dir()));
    assert_eq!(
        std::env::var_os("HOME"),
        Some(home.clone().into_os_string())
    );
    let settings = ApplicationSettings::from_environment().unwrap();
    assert_eq!(settings.config_dirs[0], home.join(".config"));
    let apps = home.join(".local/share/applications");
    fs::create_dir_all(&apps).unwrap();
    let desktop =
        "[Desktop Entry]\nType=Application\nName=Example\nExec=/bin/true\nMimeType=text/plain;\n";
    fs::write(apps.join("example.desktop"), desktop).unwrap();
    assert!(
        settings
            .installed_applications()
            .unwrap()
            .entries()
            .iter()
            .any(|e| e.id().as_str() == "example.desktop")
    );
    settings.add_startup("example.desktop", desktop).unwrap();
    settings
        .set_startup_enabled("example.desktop", false)
        .unwrap();
    assert!(!settings.startup_entries().unwrap()[0].enabled);
    settings
        .set_default_application("text/plain", "example.desktop")
        .unwrap();
    let output = std::process::Command::new("xdg-mime")
        .args(["query", "default", "text/plain"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "example.desktop"
    );
}

#[test]
fn isolated_roots_obey_precedence_and_persist_overrides() {
    let root = std::env::temp_dir().join(format!(
        "flamewm-xdg-test-{}-{}",
        std::process::id(),
        TEMP_ID.fetch_add(1, Ordering::Relaxed)
    ));
    let user = root.join("home/.config");
    let system = root.join("etc/xdg");
    let data = root.join("share");
    fs::create_dir_all(system.join("autostart")).unwrap();
    fs::create_dir_all(data.join("applications")).unwrap();
    fs::write(
        system.join("autostart/demo.desktop"),
        "[Desktop Entry]\nType=Application\nName=Demo\nExec=/bin/true\n",
    )
    .unwrap();
    fs::write(
        data.join("applications/demo.desktop"),
        "[Desktop Entry]\nType=Application\nName=Demo\nExec=/bin/true\n",
    )
    .unwrap();
    fs::write(
        system.join("mimeapps.list"),
        "[Default Applications]\ntext/plain=system.desktop;\n",
    )
    .unwrap();
    let settings = ApplicationSettings {
        config_dirs: vec![user.clone(), system.clone()],
        data_dirs: vec![data],
        desktops: vec!["test".into()],
    };
    assert_eq!(
        settings.installed_applications().unwrap().entries().len(),
        1
    );
    assert_eq!(
        settings
            .default_application("text/plain")
            .unwrap()
            .as_deref(),
        Some("system.desktop")
    );
    settings
        .set_default_application("text/plain", "demo.desktop")
        .unwrap();
    assert_eq!(
        settings
            .default_application("text/plain")
            .unwrap()
            .as_deref(),
        Some("demo.desktop")
    );
    assert!(user.join("test-mimeapps.list").exists());
    assert!(settings.startup_entries().unwrap()[0].enabled);
    settings.set_startup_enabled("demo.desktop", false).unwrap();
    assert!(!settings.startup_entries().unwrap()[0].enabled);
    assert!(
        !fs::read_to_string(system.join("autostart/demo.desktop"))
            .unwrap()
            .contains("Hidden=")
    );
    settings.set_startup_enabled("demo.desktop", true).unwrap();
    assert!(settings.startup_entries().unwrap()[0].enabled);
    settings.remove_startup("demo.desktop").unwrap();
    assert!(!settings.startup_entries().unwrap()[0].enabled);
    let custom = "[Desktop Entry]\nType=Application\nName=Custom\nExec=/bin/true\n";
    settings.add_startup("custom.desktop", custom).unwrap();
    assert!(settings.add_startup("custom.desktop", custom).is_err());
    settings.remove_startup("custom.desktop").unwrap();
    assert!(!user.join("autostart/custom.desktop").exists());
    assert!(
        settings
            .set_default_application("text/plain", "../bad.desktop")
            .is_err()
    );
    assert!(
        settings
            .set_default_application("text/plain\nInjected", "demo.desktop")
            .is_err()
    );
    assert!(fs::read_dir(&user).unwrap().all(|entry| {
        !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .ends_with(".tmp")
    }));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn hidden_handlers_are_read_like_the_catalog_reads_hidden() {
    let root = std::env::temp_dir().join(format!(
        "flamewm-xdg-hidden-{}-{}",
        std::process::id(),
        TEMP_ID.fetch_add(1, Ordering::Relaxed)
    ));
    let user_data = root.join("user");
    let system_data = root.join("system");
    for dir in [&user_data, &system_data] {
        fs::create_dir_all(dir.join("applications")).unwrap();
    }
    let entry =
        "[Desktop Entry]\nType=Application\nName=Photo\nExec=/bin/true\nMimeType=image/png;\n";
    // The higher-priority copy is hidden with a spelling the application catalog accepts, so
    // it masks the lower copy and is never offered as an installed handler.
    fs::write(
        user_data.join("applications/photos.desktop"),
        format!("{entry}Hidden=TRUE\n"),
    )
    .unwrap();
    fs::write(system_data.join("applications/photos.desktop"), entry).unwrap();
    fs::write(
            user_data.join("applications/viewer.desktop"),
            "[Desktop Entry]\nType=Application\nName=Viewer\nExec=/bin/true\nMimeType=image/jpeg;\nHidden=yes\n",
        )
        .unwrap();
    let settings = ApplicationSettings {
        config_dirs: vec![root.join("config")],
        data_dirs: vec![user_data, system_data],
        desktops: vec![],
    };
    assert_eq!(settings.installed_handlers("image/png").unwrap(), []);
    assert_eq!(settings.installed_handlers("image/jpeg").unwrap(), []);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn autostart_honors_only_show_in_and_not_show_in_for_flamewm() {
    let base = "[Desktop Entry]\nName=Example\nExec=example\n";
    assert!(autostart_enabled(base));
    assert!(autostart_enabled(&format!(
        "{base}OnlyShowIn=GNOME;FlameWM;\n"
    )));
    assert!(!autostart_enabled(&format!(
        "{base}OnlyShowIn=GNOME;KDE;\n"
    )));
    assert!(!autostart_enabled(&format!(
        "{base}NotShowIn=flamewm;FlameWM;\n"
    )));
    assert!(autostart_enabled(&format!("{base}NotShowIn=GNOME;KDE;\n")));
    assert!(autostart_enabled(&format!("{base}OnlyShowIn=;\n")));
}

#[test]
fn autostart_flags_match_the_launcher_without_regard_to_case() {
    let base = "[Desktop Entry]\nName=Example\nExec=example\n";
    // The session launcher compares both flags with `eq_ignore_ascii_case`, so a capitalised
    // flag it obeys must also read as set here instead of leaving the row shown as enabled.
    assert!(!autostart_enabled(&format!("{base}Hidden=True\n")));
    assert!(!autostart_enabled(&format!(
        "{base}X-GNOME-Autostart-enabled=FALSE\n"
    )));
    assert!(autostart_enabled(&format!(
        "{base}Hidden=false\nX-GNOME-Autostart-enabled=True\n"
    )));
}

#[test]
fn startup_toggle_changes_only_flamewm_show_in_lists() {
    let root = std::env::temp_dir().join(format!(
        "flamewm-xdg-toggle-{}-{}",
        std::process::id(),
        TEMP_ID.fetch_add(1, Ordering::Relaxed)
    ));
    let user = root.join("home/.config");
    let system = root.join("etc/xdg");
    fs::create_dir_all(user.join("autostart")).unwrap();
    fs::create_dir_all(system.join("autostart")).unwrap();
    let entry = "[Desktop Entry]\nType=Application\nName=Demo\nExec=/bin/true\n";
    fs::write(system.join("autostart/demo.desktop"), entry).unwrap();
    let settings = ApplicationSettings {
        config_dirs: vec![user.clone(), system.clone()],
        data_dirs: vec![],
        desktops: vec!["test".into()],
    };
    let user_copy = user.join("autostart/demo.desktop");

    // Disabled in Plasma: Hidden=true and a KDE-only list. A FlameWM toggle must leave Hidden alone.
    fs::write(&user_copy, format!("{entry}Hidden=true\nOnlyShowIn=KDE;\n")).unwrap();
    settings.set_startup_enabled("demo.desktop", true).unwrap();
    let text = fs::read_to_string(&user_copy).unwrap();
    assert!(text.contains("Hidden=true"));
    assert!(text.contains("OnlyShowIn=KDE;FlameWM;"));
    assert!(!text.contains("X-GNOME-Autostart-enabled"));
    settings.set_startup_enabled("demo.desktop", false).unwrap();
    let text = fs::read_to_string(&user_copy).unwrap();
    assert!(text.contains("Hidden=true"));
    assert!(text.contains("NotShowIn=FlameWM;"));

    // Plain system entry: a FlameWM disable writes NotShowIn only, and enable clears it.
    fs::remove_file(&user_copy).unwrap();
    settings.set_startup_enabled("demo.desktop", false).unwrap();
    let text = fs::read_to_string(&user_copy).unwrap();
    assert!(!text.contains("Hidden="));
    assert!(text.contains("NotShowIn=FlameWM;"));
    assert!(!settings.startup_entries().unwrap()[0].enabled);
    settings.set_startup_enabled("demo.desktop", true).unwrap();
    assert!(settings.startup_entries().unwrap()[0].enabled);
    assert_eq!(
        fs::read_to_string(system.join("autostart/demo.desktop")).unwrap(),
        entry
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn toggle_after_remove_does_not_recreate_the_user_copy() {
    let root = std::env::temp_dir().join(format!(
        "flamewm-xdg-remove-{}-{}",
        std::process::id(),
        TEMP_ID.fetch_add(1, Ordering::Relaxed)
    ));
    let user = root.join("home/.config");
    fs::create_dir_all(user.join("autostart")).unwrap();
    let user_copy = user.join("autostart/demo.desktop");
    fs::write(
        &user_copy,
        "[Desktop Entry]\nType=Application\nName=Demo\nExec=/bin/true\n",
    )
    .unwrap();
    let settings = ApplicationSettings {
        config_dirs: vec![user.clone()],
        data_dirs: vec![],
        desktops: vec!["test".into()],
    };
    settings.remove_startup("demo.desktop").unwrap();
    // A toggle whose listing predates the remove must not write the removed copy back.
    let err = settings
        .set_startup_enabled("demo.desktop", false)
        .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::NotFound);
    assert!(!user_copy.exists());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn startup_entries_skip_unreadable_files_and_keep_the_rest() {
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root =
        std::env::temp_dir().join(format!("flamewm-autostart-{}-{unique}", std::process::id()));
    let autostart = root.join("autostart");
    fs::create_dir_all(&autostart).unwrap();
    fs::write(
        autostart.join("good.desktop"),
        "[Desktop Entry]\nExec=good\n",
    )
    .unwrap();
    fs::write(autostart.join("binary.desktop"), [0xff, 0xfe, 0x00]).unwrap();
    fs::create_dir(autostart.join("dir.desktop")).unwrap();
    std::os::unix::fs::symlink(
        autostart.join("missing-target"),
        autostart.join("dangling.desktop"),
    )
    .unwrap();
    let settings = ApplicationSettings {
        config_dirs: vec![root.clone()],
        data_dirs: Vec::new(),
        desktops: Vec::new(),
    };
    let ids: Vec<String> = settings
        .startup_entries()
        .unwrap()
        .into_iter()
        .map(|entry| entry.id)
        .collect();
    assert_eq!(ids, vec!["good.desktop".to_owned()]);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn unreadable_user_entry_masks_the_system_entry_like_the_session_launcher() {
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "flamewm-autostart-mask-{}-{unique}",
        std::process::id()
    ));
    let user = root.join("user");
    let system = root.join("system");
    fs::create_dir_all(user.join("autostart")).unwrap();
    fs::create_dir_all(system.join("autostart")).unwrap();
    fs::write(user.join("autostart/shared.desktop"), [0xff, 0xfe, 0x00]).unwrap();
    fs::write(
        system.join("autostart/shared.desktop"),
        "[Desktop Entry]\nExec=shared\n",
    )
    .unwrap();
    std::os::unix::fs::symlink(
        user.join("autostart/missing-target"),
        user.join("autostart/gone.desktop"),
    )
    .unwrap();
    fs::write(
        system.join("autostart/gone.desktop"),
        "[Desktop Entry]\nExec=gone\n",
    )
    .unwrap();
    let settings = ApplicationSettings {
        config_dirs: vec![user, system],
        data_dirs: Vec::new(),
        desktops: Vec::new(),
    };
    let ids: Vec<String> = settings
        .startup_entries()
        .unwrap()
        .into_iter()
        .map(|entry| entry.id)
        .collect();
    assert_eq!(ids, vec!["gone.desktop".to_owned()]);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn desktop_entry_edit_preserves_other_groups_and_flags() {
    let original = "# fixture\n[Desktop Entry]\nName=Example\nExec=example --flag\nHidden=true\nX-GNOME-Autostart-enabled=false\n[Desktop Action New]\nExec=example --new\n";
    assert!(!autostart_enabled(original));
    let edited = set_value(original, "Desktop Entry", "Hidden", "false").unwrap();
    assert!(!autostart_enabled(&edited));
    let edited = set_value(
        &edited,
        "Desktop Entry",
        "X-GNOME-Autostart-enabled",
        "true",
    )
    .unwrap();
    assert!(autostart_enabled(&edited));
    assert_eq!(
        value(&edited, "Desktop Entry", "Exec"),
        Some("example --flag")
    );
    assert!(edited.contains("[Desktop Action New]\nExec=example --new\n"));
    assert_eq!(
        set_value(&edited, "Desktop Entry", "Hidden", "false").unwrap(),
        edited
    );
}

#[test]
fn mimeapps_edit_preserves_associations_and_other_defaults() {
    let original = "[Default Applications]\ntext/plain=old.desktop;\nx-scheme-handler/http=browser.desktop;\n[Added Associations]\ntext/plain=old.desktop;other.desktop;\n";
    let edited = set_value(
        original,
        "Default Applications",
        "text/plain",
        "new.desktop;",
    )
    .unwrap();
    assert_eq!(
        value(&edited, "Default Applications", "text/plain"),
        Some("new.desktop;")
    );
    assert_eq!(
        value(&edited, "Added Associations", "text/plain"),
        Some("old.desktop;other.desktop;")
    );
    assert_eq!(
        value(&edited, "Default Applications", "x-scheme-handler/http"),
        Some("browser.desktop;")
    );
    assert_eq!(
        set_value(
            &edited,
            "Default Applications",
            "text/plain",
            "new.desktop;"
        )
        .unwrap(),
        edited
    );
}

#[test]
fn rejects_line_injection_and_creates_missing_group() {
    assert!(set_value("", "Desktop Entry", "Name", "ok\nExec=bad").is_err());
    assert_eq!(
        set_value(
            "# comment\n",
            "Default Applications",
            "text/plain",
            "a.desktop;"
        )
        .unwrap(),
        "# comment\n[Default Applications]\ntext/plain=a.desktop;\n"
    );
}

#[test]
fn installed_handlers_are_sorted_within_each_root_and_keep_root_precedence() {
    let root = std::env::temp_dir().join(format!(
        "flamewm-xdg-handlers-{}-{}",
        std::process::id(),
        TEMP_ID.fetch_add(1, Ordering::Relaxed)
    ));
    let user = root.join("user");
    let user_apps = user.join("applications");
    let system = root.join("system");
    let system_apps = system.join("applications");
    fs::create_dir_all(&user_apps).unwrap();
    fs::create_dir_all(&system_apps).unwrap();
    let entry = |name: &str| {
        format!(
            "[Desktop Entry]\nType=Application\nName={name}\nExec=/bin/true\nMimeType=text/plain;\n"
        )
    };
    // Create the entries out of order, and let a higher-priority root mask one ID.
    fs::write(system_apps.join("z.desktop"), entry("System Z")).unwrap();
    fs::write(system_apps.join("b.desktop"), entry("System B")).unwrap();
    fs::write(user_apps.join("y.desktop"), entry("User Y")).unwrap();
    fs::write(user_apps.join("a.desktop"), entry("User A")).unwrap();
    fs::write(user_apps.join("b.desktop"), entry("User B")).unwrap();
    let settings = ApplicationSettings {
        config_dirs: vec![root.join("config")],
        data_dirs: vec![user, system],
        desktops: Vec::new(),
    };
    let ids: Vec<_> = settings
        .installed_handlers("text/plain")
        .unwrap()
        .into_iter()
        .map(|handler| handler.id)
        .collect();
    assert_eq!(ids, ["a.desktop", "b.desktop", "y.desktop", "z.desktop"]);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn stamp_is_stable_until_a_watched_path_changes() {
    let root = std::env::temp_dir().join(format!(
        "flamewm-xdg-stamp-{}-{}",
        std::process::id(),
        TEMP_ID.fetch_add(1, Ordering::Relaxed)
    ));
    let user = root.join("home/.config");
    let data = root.join("share");
    let settings = ApplicationSettings {
        config_dirs: vec![user.clone()],
        data_dirs: vec![data.clone()],
        desktops: Vec::new(),
    };
    let absent = settings.stamp();
    assert_eq!(
        settings.stamp(),
        absent,
        "an untouched tree keeps its stamp"
    );
    fs::create_dir_all(user.join("autostart")).unwrap();
    fs::create_dir_all(data.join("applications")).unwrap();
    fs::write(
        user.join("autostart/demo.desktop"),
        "[Desktop Entry]\nType=Application\nName=Demo\nExec=/bin/true\n",
    )
    .unwrap();
    let present = settings.stamp();
    assert_ne!(present, absent, "a new autostart entry must move the stamp");
    assert_eq!(
        settings.stamp(),
        present,
        "a settled tree keeps its stamp across reads"
    );
    settings.remove_startup("demo.desktop").unwrap();
    assert_ne!(
        settings.stamp(),
        present,
        "a removed autostart entry must move the stamp"
    );
}

#[test]
fn reused_watch_stamps_like_a_fresh_walk() {
    let root = std::env::temp_dir().join(format!(
        "flamewm-xdg-watch-{}-{}",
        std::process::id(),
        TEMP_ID.fetch_add(1, Ordering::Relaxed)
    ));
    let settings = ApplicationSettings {
        config_dirs: vec![root.join("config")],
        data_dirs: vec![root.join("share")],
        desktops: vec!["flamewm".to_owned()],
    };
    let watch = settings.watch();
    assert_eq!(settings.stamp_with(&watch), settings.stamp());
    fs::create_dir_all(root.join("config/autostart")).unwrap();
    fs::create_dir_all(root.join("share/applications")).unwrap();
    assert_eq!(
        settings.stamp_with(&watch),
        settings.stamp(),
        "a cached watch list must observe the same paths as a fresh one"
    );
    assert_ne!(
        settings.stamp_with(&watch),
        XdgStamp::default(),
        "the watch list must cover the created directories"
    );
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn same_size_atomic_rewrite_moves_the_stamp_within_one_timestamp_tick() {
    let root = std::env::temp_dir().join(format!(
        "flamewm-xdg-atomic-{}-{}",
        std::process::id(),
        TEMP_ID.fetch_add(1, Ordering::Relaxed)
    ));
    let user = root.join("config");
    fs::create_dir_all(&user).unwrap();
    let settings = ApplicationSettings {
        config_dirs: vec![user.clone()],
        data_dirs: vec![root.join("share")],
        desktops: Vec::new(),
    };
    // Both texts have the same length. The modification time is pinned to one value, so only
    // the inode can tell the two files apart.
    let tick = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let mimeapps = user.join("mimeapps.list");
    fs::write(&mimeapps, "[Default Applications]\n").unwrap();
    fs::File::options()
        .write(true)
        .open(&mimeapps)
        .unwrap()
        .set_modified(tick)
        .unwrap();
    let before = settings.stamp();
    // Rewritten the way the atomic writer does it: a sibling temp renamed over the path.
    let temp = user.join("mimeapps.list.next");
    fs::write(&temp, "[Default Associations]\n").unwrap();
    fs::File::options()
        .write(true)
        .open(&temp)
        .unwrap()
        .set_modified(tick)
        .unwrap();
    fs::rename(&temp, &mimeapps).unwrap();
    assert_ne!(
        settings.stamp(),
        before,
        "a same-size atomic rewrite must move the stamp"
    );
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn held_config_lock_gives_up_instead_of_blocking_forever() {
    let dir = std::env::temp_dir().join(format!(
        "flamewm-lock-wait-{}-{}",
        std::process::id(),
        TEMP_ID.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&dir).unwrap();
    let target = dir.join("mimeapps.list");
    let held = acquire_exclusive(open_lock_file(&target).unwrap(), Duration::ZERO).unwrap();
    let started = Instant::now();
    // A second open file description contends with the first even inside one process.
    let error =
        acquire_exclusive(open_lock_file(&target).unwrap(), Duration::from_millis(30)).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "a held lock must not block the caller for long"
    );
    drop(held);
    acquire_exclusive(open_lock_file(&target).unwrap(), Duration::ZERO)
        .expect("the lock is free once released");
    fs::remove_dir_all(&dir).unwrap();
}
