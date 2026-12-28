use super::*;
use crate::desktop_entry::{desktop_entry_labels, select_localized};
use std::time::{SystemTime, UNIX_EPOCH};

#[test]
fn spawn_reaped_leaves_no_zombie_after_the_child_exits() {
    let pid = spawn_reaped(&mut Command::new("true")).expect("spawn true");
    let proc_entry = PathBuf::from(format!("/proc/{pid}"));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    // The waiter thread reaps the child, so its /proc entry disappears; a zombie would stay.
    while proc_entry.exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(!proc_entry.exists(), "child {pid} was not reaped");
}

fn scratch_apps_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "flamewm-rescan-{tag}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn desktop(name: &str) -> String {
    format!("[Desktop Entry]\nType=Application\nName={name}\nExec=run-{name}\n")
}

#[test]
fn refresh_is_gated_on_application_dir_mtime() {
    let dir = scratch_apps_dir("gate");
    let dirs = std::slice::from_ref(&dir);
    let t1 = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    let t2 = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_800_000_000);
    fs::File::open(&dir).unwrap().set_modified(t1).unwrap();
    let shared = SharedApplicationCatalog::new(ApplicationCatalog::from_dirs(dirs).unwrap());
    shared.rescan_from_dirs(dirs).unwrap();

    // Entry added with the dir mtime pinned back to t1: the gate must not read the dir.
    fs::write(dir.join("late.desktop"), desktop("Late")).unwrap();
    fs::File::open(&dir).unwrap().set_modified(t1).unwrap();
    assert!(shared.refresh_if_dirs_changed(dirs).unwrap().is_empty());
    assert!(
        shared
            .current()
            .find(&DesktopAppId::new("late.desktop"))
            .is_err()
    );

    // A real mtime change triggers the rescan and reports the new entry.
    fs::File::open(&dir).unwrap().set_modified(t2).unwrap();
    let delta = shared.refresh_if_dirs_changed(dirs).unwrap();
    assert_eq!(delta.added, vec![DesktopAppId::new("late.desktop")]);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn launcher_open_refresh_lists_new_entry_then_stays_gated() {
    // Pins the launcher-open sequence: a new .desktop plus a bumped dir mtime is listed once,
    // and the next open with an unchanged mtime reads nothing.
    let dir = scratch_apps_dir("open");
    let dirs = std::slice::from_ref(&dir);
    let t1 = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    let t2 = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_800_000_000);
    fs::File::open(&dir).unwrap().set_modified(t1).unwrap();
    let shared = SharedApplicationCatalog::new(ApplicationCatalog::from_dirs(dirs).unwrap());
    shared.rescan_from_dirs(dirs).unwrap();

    fs::write(dir.join("fresh.desktop"), desktop("Fresh")).unwrap();
    fs::File::open(&dir).unwrap().set_modified(t2).unwrap();
    let delta = shared.refresh_if_dirs_changed(dirs).unwrap();
    assert_eq!(delta.added, vec![DesktopAppId::new("fresh.desktop")]);
    assert!(
        shared
            .current()
            .find(&DesktopAppId::new("fresh.desktop"))
            .is_ok()
    );

    assert!(shared.refresh_if_dirs_changed(dirs).unwrap().is_empty());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn launch_miss_refreshes_once_and_resolves_new_entry() {
    let dir = scratch_apps_dir("resolve-hit-after-miss");
    let dirs = std::slice::from_ref(&dir);
    let t1 = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    let t2 = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_800_000_000);
    fs::File::open(&dir).unwrap().set_modified(t1).unwrap();
    let shared = SharedApplicationCatalog::new(ApplicationCatalog::from_dirs(dirs).unwrap());
    shared.rescan_from_dirs(dirs).unwrap();

    fs::write(dir.join("installed.desktop"), desktop("Installed")).unwrap();
    fs::File::open(&dir).unwrap().set_modified(t2).unwrap();
    let id = DesktopAppId::new("installed.desktop");
    let resolved = resolve_with_refresh(&shared, dirs, &id, |entry| {
        assert_eq!(entry.application.name, "Installed");
        Ok(())
    });
    assert!(resolved.is_ok());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn launch_miss_without_dir_change_fails_without_reading_dirs() {
    let dir = scratch_apps_dir("resolve-miss");
    let dirs = std::slice::from_ref(&dir);
    let t1 = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    fs::File::open(&dir).unwrap().set_modified(t1).unwrap();
    let shared = SharedApplicationCatalog::new(ApplicationCatalog::from_dirs(dirs).unwrap());
    shared.rescan_from_dirs(dirs).unwrap();

    // Entry written with the mtime pinned back: the gate skips the rescan, so the miss stays a miss.
    fs::write(dir.join("hidden.desktop"), desktop("Hidden")).unwrap();
    fs::File::open(&dir).unwrap().set_modified(t1).unwrap();
    let id = DesktopAppId::new("hidden.desktop");
    let mut called = false;
    let resolved = resolve_with_refresh(&shared, dirs, &id, |_| {
        called = true;
        Ok(())
    });
    assert!(resolved.is_err());
    assert!(!called);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn launch_hit_skips_refresh_entirely() {
    let dir = scratch_apps_dir("resolve-direct");
    fs::write(dir.join("known.desktop"), desktop("Known")).unwrap();
    let dirs = std::slice::from_ref(&dir);
    let shared = SharedApplicationCatalog::new(ApplicationCatalog::from_dirs(dirs).unwrap());
    let mut called = false;
    let resolved = resolve_with_refresh(&shared, dirs, &DesktopAppId::new("known.desktop"), |_| {
        called = true;
        Ok(())
    });
    assert!(resolved.is_ok() && called);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn rescan_reports_added_changed_and_removed_entries() {
    let dir = scratch_apps_dir("delta");
    fs::write(dir.join("keep.desktop"), desktop("Keep")).unwrap();
    fs::write(dir.join("gone.desktop"), desktop("Gone")).unwrap();
    let shared = SharedApplicationCatalog::new(
        ApplicationCatalog::from_dirs(std::slice::from_ref(&dir)).unwrap(),
    );

    fs::write(dir.join("keep.desktop"), desktop("Renamed")).unwrap();
    fs::remove_file(dir.join("gone.desktop")).unwrap();
    fs::write(dir.join("new.desktop"), desktop("New")).unwrap();
    let delta = shared.rescan_from_dirs(std::slice::from_ref(&dir)).unwrap();

    assert_eq!(delta.added, vec![DesktopAppId::new("new.desktop")]);
    assert_eq!(delta.removed, vec![DesktopAppId::new("gone.desktop")]);
    assert_eq!(delta.changed, vec![DesktopAppId::new("keep.desktop")]);
    let current = shared.current();
    assert_eq!(
        current
            .find(&DesktopAppId::new("keep.desktop"))
            .unwrap()
            .name(),
        "Renamed"
    );
    assert!(current.find(&DesktopAppId::new("gone.desktop")).is_err());
    let again = shared.rescan_from_dirs(std::slice::from_ref(&dir)).unwrap();
    assert!(again.is_empty(), "unchanged dirs must yield an empty delta");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn snapshots_taken_before_rescan_stay_valid() {
    let dir = scratch_apps_dir("snapshot");
    fs::write(dir.join("old.desktop"), desktop("Old")).unwrap();
    let shared = SharedApplicationCatalog::new(
        ApplicationCatalog::from_dirs(std::slice::from_ref(&dir)).unwrap(),
    );
    let before = shared.current();
    fs::remove_file(dir.join("old.desktop")).unwrap();
    shared.rescan_from_dirs(std::slice::from_ref(&dir)).unwrap();
    assert_eq!(before.entries().len(), 1);
    assert_eq!(shared.current().entries(), []);
    let _ = fs::remove_dir_all(&dir);
}

fn fixture() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "flamewm-applications-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(path.join("applications/nested")).unwrap();
    fs::write(path.join("applications/nested/example.desktop"), "[Desktop Entry]\nType=Application\nName=Example Tool\nGenericName=Editor\nComment=Fixture\nKeywords=write;fixture;\nCategories=Utility;\nIcon=example\nExec=fixture %U --literal=DISPLAY=:9\n").unwrap();
    fs::write(
        path.join("applications/nested/hidden.desktop"),
        "[Desktop Entry]\nType=Application\nName=Hidden\nHidden=true\nExec=hidden\n",
    )
    .unwrap();
    path
}

#[test]
fn mime_handler_catalog_includes_nodisplay_and_ignores_one_bad_launcher() {
    let root = fixture();
    let dir = root.join("handlers");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("nodisplay.desktop"),
        "[Desktop Entry]\nType=Application\nName=Viewer\nNoDisplay=true\nExec=viewer %F\n",
    )
    .unwrap();
    // Invalid UTF-8 makes read_to_string fail; discovery must skip it, not abort.
    fs::write(dir.join("broken.desktop"), [0xff_u8, 0xfe, 0x00]).unwrap();
    let handlers =
        ApplicationCatalog::from_dirs_with_visibility(std::slice::from_ref(&dir), true).unwrap();
    assert!(
        handlers
            .entries()
            .iter()
            .any(|e| e.application.name == "Viewer")
    );
    let start_menu = ApplicationCatalog::from_dirs(std::slice::from_ref(&dir)).unwrap();
    assert!(
        start_menu
            .entries()
            .iter()
            .all(|e| e.application.name != "Viewer")
    );
}

#[test]
fn catalog_precedence_search_and_desktop_id() {
    let root = fixture();
    let catalog = ApplicationCatalog::from_dirs(&[root.join("applications")]).unwrap();
    assert_eq!(catalog.entries().len(), 1);
    assert_eq!(catalog.entries()[0].id.as_str(), "nested-example.desktop");
    assert_eq!(catalog.search("fixture")[0].name, "Example Tool");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn strict_exec_argv_keeps_nested_display_literal() {
    let app = DesktopApplication {
        id: DesktopAppId::new("example.desktop"),
        name: "Example".into(),
        generic_name: String::new(),
        comment: String::new(),
        startup_wm_class: String::new(),
        argv: Vec::new(),
        keywords: Vec::new(),
        icon_name: "icon".into(),
        categories: Vec::new(),
    };
    let options = ApplicationLaunchOptions {
        extra_args: vec!["--extra".into()],
        uris: vec!["file:///tmp/a b".into()],
    };
    assert_eq!(
        expand_exec("program %U --literal=DISPLAY=:9", &app, &options).unwrap(),
        vec![
            "program",
            "file:///tmp/a b",
            "--literal=DISPLAY=:9",
            "--extra"
        ]
    );
}

#[cfg(target_os = "linux")]
#[test]
fn spawned_application_is_reaped_after_exit() {
    let pid = spawn_reaped_with_id(&mut Command::new("true"), None, None).unwrap();
    let proc_entry = PathBuf::from(format!("/proc/{pid}"));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    // A zombie keeps /proc/<pid> alive; reaping removes it.
    while proc_entry.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "child {pid} was not reaped"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[test]
fn spawn_of_a_missing_program_is_an_error() {
    let mut missing = Command::new("/nonexistent/flamewm-no-such-app");
    let result = spawn_reaped_with_id(&mut missing, None, None);
    assert!(
        result.is_err(),
        "a program that cannot start must report an error"
    );
}

#[test]
fn spawn_plan_carries_path_and_kde_environment_for_dolphin_only() {
    let options = ApplicationLaunchOptions::default();
    let dolphin = DesktopEntry::from_text(
        Path::new("/apps/org.kde.dolphin.desktop"),
        "[Desktop Entry]\nType=Application\nName=Dolphin\nExec=dolphin %U\nPath=/srv/files\n",
    )
    .unwrap()
    .unwrap();
    let plan = dolphin.spawn_plan(&options).unwrap();
    assert_eq!(plan.argv, vec!["dolphin"]);
    assert_eq!(plan.working_dir, Some(PathBuf::from("/srv/files")));
    assert!(plan.env.contains(&("QT_QPA_PLATFORMTHEME", "KDE")));
    assert!(plan.env.contains(&("KDE_SESSION_VERSION", "6")));

    let plain = DesktopEntry::from_text(
        Path::new("/apps/example.desktop"),
        "[Desktop Entry]\nType=Application\nName=Example\nExec=example\n",
    )
    .unwrap()
    .unwrap();
    let plan = plain.spawn_plan(&options).unwrap();
    assert_eq!(plan.working_dir, None);
    assert_eq!(plan.env.len(), 0);
}

/// A Chromium-shaped entry (`Exec` with a standalone `%U`, a `%%` escape, `StartupNotify`,
/// `DBusActivatable`) must expand to the argv the compositor execs, with and without a URI.
/// Pins the Exec contract behind the start-menu launch (issue #502).
#[test]
fn chromium_shaped_entry_expands_field_codes_for_start_menu_and_uri_launches() {
    let entry = DesktopEntry::from_text(
        Path::new("/apps/helium.desktop"),
        "[Desktop Entry]\nType=Application\nName=Helium\n\
         Exec=/opt/helium/helium-browser --profile-directory=Default 100%% %U\n\
         Icon=helium\nStartupWMClass=helium\nStartupNotify=true\nDBusActivatable=true\n",
    )
    .unwrap()
    .unwrap();

    let start_menu = entry.argv(&ApplicationLaunchOptions::default()).unwrap();
    assert_eq!(
        start_menu,
        vec![
            "/opt/helium/helium-browser",
            "--profile-directory=Default",
            "100%",
        ]
    );

    let with_uri = entry
        .argv(&ApplicationLaunchOptions {
            uris: vec!["https://example.test/".to_owned()],
            ..ApplicationLaunchOptions::default()
        })
        .unwrap();
    assert_eq!(
        with_uri,
        vec![
            "/opt/helium/helium-browser",
            "--profile-directory=Default",
            "100%",
            "https://example.test/",
        ]
    );

    // A DBus-activatable entry that still carries Exec is launched through Exec.
    let plan = entry
        .spawn_plan(&ApplicationLaunchOptions::default())
        .unwrap();
    assert_eq!(plan.argv[0], "/opt/helium/helium-browser");
    assert_eq!(plan.working_dir, None);
}

fn app_with_icon(icon: &str) -> DesktopApplication {
    DesktopApplication {
        id: DesktopAppId::new("example.desktop"),
        name: "Example".into(),
        generic_name: String::new(),
        comment: String::new(),
        startup_wm_class: String::new(),
        argv: Vec::new(),
        keywords: Vec::new(),
        icon_name: icon.into(),
        categories: Vec::new(),
    }
}

#[test]
fn expand_exec_ignores_deprecated_field_codes() {
    let options = ApplicationLaunchOptions {
        extra_args: Vec::new(),
        uris: vec!["file:///tmp/a".into()],
    };
    assert_eq!(
        expand_exec("prog %d %U", &app_with_icon(""), &options).unwrap(),
        vec!["prog", "file:///tmp/a"]
    );
    assert_eq!(
        expand_exec(
            "prog %d %D %n %N %v %m",
            &app_with_icon(""),
            &ApplicationLaunchOptions::default()
        )
        .unwrap(),
        vec!["prog"]
    );
}

#[test]
fn expand_exec_guards_dash_leading_paths_but_not_uris() {
    let options = ApplicationLaunchOptions {
        extra_args: Vec::new(),
        uris: vec!["-rf".into()],
    };
    assert_eq!(
        expand_exec("prog %f", &app_with_icon(""), &options).unwrap(),
        vec!["prog", "./-rf"]
    );
    assert_eq!(
        expand_exec("prog %U", &app_with_icon(""), &options).unwrap(),
        vec!["prog", "./-rf"]
    );
    assert_eq!(
        expand_exec("prog --file=%f", &app_with_icon(""), &options).unwrap(),
        vec!["prog", "--file=-rf"]
    );
    let uri = ApplicationLaunchOptions {
        extra_args: Vec::new(),
        uris: vec!["-x://host/p".into()],
    };
    assert_eq!(
        expand_exec("prog %U", &app_with_icon(""), &uri).unwrap(),
        vec!["prog", "-x://host/p"]
    );
}

#[test]
fn expand_exec_embedded_list_codes_do_not_fail_the_entry() {
    let none = ApplicationLaunchOptions::default();
    let one = ApplicationLaunchOptions {
        extra_args: Vec::new(),
        uris: vec!["file:///tmp/a".into()],
    };
    assert_eq!(
        expand_exec("sh -c \"xdg-open %U\"", &app_with_icon(""), &none).unwrap(),
        vec!["sh", "-c", "xdg-open "]
    );
    assert_eq!(
        expand_exec("sh -c \"xdg-open %U\"", &app_with_icon(""), &one).unwrap(),
        vec!["sh", "-c", "xdg-open file:///tmp/a"]
    );
    assert_eq!(
        expand_exec("app --input=%F", &app_with_icon(""), &none).unwrap(),
        vec!["app", "--input="]
    );
    assert_eq!(
        expand_exec("app --input=%F", &app_with_icon(""), &one).unwrap(),
        vec!["app", "--input=/tmp/a"]
    );
}

#[test]
fn expand_exec_keeps_quoted_empty_argument_and_drops_empty_field_codes() {
    let options = ApplicationLaunchOptions::default();
    assert_eq!(
        expand_exec(r#"env "" cmd"#, &app_with_icon(""), &options).unwrap(),
        vec!["env", "", "cmd"]
    );
    assert_eq!(
        expand_exec("prog %f '' %d", &app_with_icon(""), &options).unwrap(),
        vec!["prog", ""]
    );
}

#[test]
fn expand_exec_standalone_codes_without_uris_and_percent_literal() {
    let options = ApplicationLaunchOptions::default();
    // Empty icon: %i contributes nothing; %F and %u contribute nothing without uris.
    assert_eq!(
        expand_exec("prog %F %u %i %%", &app_with_icon(""), &options).unwrap(),
        vec!["prog", "%"]
    );
    // Non-empty icon: %i pushes the --icon pair before the %% literal.
    assert_eq!(
        expand_exec("prog %F %u %i %%", &app_with_icon("example"), &options).unwrap(),
        vec!["prog", "--icon", "example", "%"]
    );
}

#[test]
fn expand_exec_icon_pair_stays_in_place_and_embedded_icon_is_dropped() {
    let options = ApplicationLaunchOptions::default();
    // A whole-token %i keeps its position between the neighbouring arguments.
    assert_eq!(
        expand_exec("app a %i b", &app_with_icon("example"), &options).unwrap(),
        vec!["app", "a", "--icon", "example", "b"]
    );
    // An embedded %i has no two-argument form: no icon pair, and the surrounding text stays.
    assert_eq!(
        expand_exec("app --x=%i", &app_with_icon("example"), &options).unwrap(),
        vec!["app", "--x="]
    );
}

#[test]
fn terminal_true_entries_are_marked_for_terminal_wrapping() {
    let root = std::env::temp_dir().join(format!("flamewm-term-entry-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let term = write_entry(
        &root,
        "htop.desktop",
        "[Desktop Entry]\nType=Application\nName=htop\nExec=htop %U\nTerminal=true\n",
    );
    let gui = write_entry(
        &root,
        "gui.desktop",
        "[Desktop Entry]\nType=Application\nName=gui\nExec=gui\nTerminal=false\n",
    );
    assert!(DesktopEntry::from_file(&term).unwrap().unwrap().terminal);
    assert!(!DesktopEntry::from_file(&gui).unwrap().unwrap().terminal);
    let gui_entry = DesktopEntry::from_file(&gui).unwrap().unwrap();
    assert_eq!(
        gui_entry
            .argv(&ApplicationLaunchOptions::default())
            .unwrap(),
        vec!["gui"]
    );
    fs::remove_dir_all(&root).unwrap();
}

fn write_entry(root: &Path, name: &str, body: &str) -> PathBuf {
    let path = root.join(name);
    fs::write(&path, body).unwrap();
    path
}

#[test]
fn from_file_exposes_name_icon_exec() {
    let root = fixture();
    let path = write_entry(
        &root,
        "entry.desktop",
        "[Desktop Entry]\nType=Application\nName=Entry Name\nIcon=entry-icon\nExec=myapp --flag\n",
    );
    let entry = DesktopEntry::from_file(&path).unwrap().unwrap();
    assert_eq!(entry.name(), "Entry Name");
    assert_eq!(entry.icon(), "entry-icon");
    assert_eq!(entry.exec(), "myapp --flag");
    assert_eq!(entry.application().name, "Entry Name");
    assert_eq!(entry.path(), path.as_path());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn from_file_absolute_icon_path() {
    let root = fixture();
    let path = write_entry(
        &root,
        "absolute.desktop",
        "[Desktop Entry]\nType=Application\nName=Absolute\nIcon=/usr/share/icons/absolute.png\nExec=myapp\n",
    );
    let entry = DesktopEntry::from_file(&path).unwrap().unwrap();
    assert_eq!(entry.icon(), "/usr/share/icons/absolute.png");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn from_file_icon_name() {
    let root = fixture();
    let path = write_entry(
        &root,
        "named.desktop",
        "[Desktop Entry]\nType=Application\nName=Named\nIcon=text-editor\nExec=myapp\n",
    );
    let entry = DesktopEntry::from_file(&path).unwrap().unwrap();
    assert_eq!(entry.icon(), "text-editor");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn from_file_expands_field_codes() {
    let root = fixture();
    let path = write_entry(
        &root,
        "codes.desktop",
        "[Desktop Entry]\nType=Application\nName=Field Codes\nIcon=icon\nExec=myapp %c %k %f\n",
    );
    let entry = DesktopEntry::from_file(&path).unwrap().unwrap();
    let options = ApplicationLaunchOptions {
        extra_args: Vec::new(),
        uris: vec!["file:///tmp/input".into()],
    };
    let argv = entry.argv(&options).unwrap();
    let desktop = path.to_string_lossy().into_owned();
    assert_eq!(
        argv,
        vec![
            "myapp".to_owned(),
            "Field Codes".to_owned(),
            desktop,
            "/tmp/input".to_owned(),
        ]
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn expand_exec_file_codes_receive_local_paths_and_url_codes_keep_uris() {
    let options = ApplicationLaunchOptions {
        extra_args: Vec::new(),
        uris: vec!["file:///tmp/a%20b".into(), "https://example.org/x y".into()],
    };
    assert_eq!(
        expand_exec("prog %f", &app_with_icon(""), &options).unwrap(),
        vec!["prog", "/tmp/a b"]
    );
    assert_eq!(
        expand_exec("prog %F", &app_with_icon(""), &options).unwrap(),
        vec!["prog", "/tmp/a b", "https://example.org/x y"]
    );
    assert_eq!(
        expand_exec("prog --file=%f", &app_with_icon(""), &options).unwrap(),
        vec!["prog", "--file=/tmp/a b"]
    );
    assert_eq!(
        expand_exec("prog %u", &app_with_icon(""), &options).unwrap(),
        vec!["prog", "file:///tmp/a%20b"]
    );
    assert_eq!(
        expand_exec("prog %U", &app_with_icon(""), &options).unwrap(),
        vec!["prog", "file:///tmp/a%20b", "https://example.org/x y"]
    );
}

#[test]
fn expand_exec_file_codes_keep_non_local_file_uris() {
    let options = ApplicationLaunchOptions {
        extra_args: Vec::new(),
        uris: vec!["file://host/tmp/a".into()],
    };
    assert_eq!(
        expand_exec("prog %f", &app_with_icon(""), &options).unwrap(),
        vec!["prog", "file://host/tmp/a"]
    );
}

#[test]
fn from_file_missing_exec_is_none() {
    let root = fixture();
    let path = write_entry(
        &root,
        "noexec.desktop",
        "[Desktop Entry]\nType=Application\nName=No Exec\nIcon=icon\n",
    );
    assert!(DesktopEntry::from_file(&path).unwrap().is_none());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn from_file_hidden_is_none() {
    let root = fixture();
    let path = write_entry(
        &root,
        "hidden-entry.desktop",
        "[Desktop Entry]\nType=Application\nName=Hidden Entry\nHidden=true\nExec=myapp\n",
    );
    assert!(DesktopEntry::from_file(&path).unwrap().is_none());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn placed_entry_ignores_menu_only_visibility_keys() {
    let root = fixture();
    let text = "[Desktop Entry]\nType=Application\nName=Shortcut\nIcon=shortcut-icon\nExec=shortcut\n\
                NoDisplay=true\nOnlyShowIn=NoSuchDesktop;\n";
    let path = write_entry(&root, "placed.desktop", text);
    assert!(DesktopEntry::from_file(&path).unwrap().is_none());
    assert!(DesktopEntry::from_text(&path, text).unwrap().is_none());
    let placed = DesktopEntry::from_placed_file_with_id(&path, desktop_id_for_path(&path))
        .unwrap()
        .unwrap();
    assert_eq!(placed.icon(), "shortcut-icon");
    let placed_text = DesktopEntry::from_placed_text(&path, text)
        .unwrap()
        .unwrap();
    assert_eq!(placed_text.icon(), "shortcut-icon");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn placed_entry_still_rejects_hidden_and_unavailable_try_exec() {
    let root = fixture();
    let hidden = "[Desktop Entry]\nType=Application\nName=Hidden\nHidden=true\nExec=shortcut\n";
    let missing = "[Desktop Entry]\nType=Application\nName=Missing\nExec=shortcut\n\
                   TryExec=/nonexistent/flamewm-placed-test\n";
    let hidden_path = write_entry(&root, "placed-hidden.desktop", hidden);
    let missing_path = write_entry(&root, "placed-missing.desktop", missing);
    assert!(
        DesktopEntry::from_placed_text(&hidden_path, hidden)
            .unwrap()
            .is_none()
    );
    assert!(
        DesktopEntry::from_placed_text(&missing_path, missing)
            .unwrap()
            .is_none()
    );
    fs::remove_dir_all(root).unwrap();
}

fn identity_catalog() -> ApplicationCatalog {
    fn entry(id: &str, name: &str, wm_class: &str, exec: &str) -> DesktopEntry {
        DesktopEntry {
            id: DesktopAppId::new(id),
            application: DesktopApplication {
                id: DesktopAppId::new(id),
                name: name.into(),
                generic_name: String::new(),
                comment: String::new(),
                startup_wm_class: wm_class.into(),
                argv: Vec::new(),
                keywords: Vec::new(),
                icon_name: String::new(),
                categories: Vec::new(),
            },
            path: PathBuf::from(format!("/tmp/{id}")),
            working_dir: None,
            exec: exec.into(),
            startup_notify: None,
            terminal: false,
            no_display: false,
            base_name: None,
        }
    }
    let mut catalog = ApplicationCatalog {
        applications: vec![
            entry(
                "org.kde.dolphin.desktop",
                "Dolphin",
                "dolphin",
                "dolphin %U",
            ),
            entry(
                "firefox.desktop",
                "Firefox",
                "firefox",
                "/usr/lib/firefox/firefox %u",
            ),
            entry(
                "org.prismlauncher.PrismLauncher.desktop",
                "Prism Launcher",
                "PrismLauncher",
                "prismlauncher",
            ),
            entry("myeditor.desktop", "MyEditor", "", "myeditor"),
            entry("myeditor-pro.desktop", "MyEditor Pro", "", "myeditor-pro"),
        ],
        by_wm_class: std::collections::BTreeMap::new(),
        by_id: std::collections::BTreeMap::new(),
        by_stem: std::collections::BTreeMap::new(),
        by_exec: std::collections::BTreeMap::new(),
        search_fields: Vec::new(),
    };
    catalog.rebuild_indexes();
    catalog
}

#[test]
fn search_matches_each_field_case_insensitively_without_cross_field_matches() {
    let mut catalog = identity_catalog();
    // Give the first entry a keyword and check that matching works per field, not across
    // the joined text of several fields.
    catalog.applications[0].application.keywords = vec!["Files Browser".to_owned()];
    catalog.rebuild_indexes();
    let names = |query: &str| -> Vec<String> {
        catalog
            .search(query)
            .into_iter()
            .map(|app| app.name)
            .collect()
    };
    assert_eq!(names("FILES browser"), ["Dolphin"]);
    assert_eq!(names("prism"), ["Prism Launcher"]);
    // Name "MyEditor" and id "myeditor-pro.desktop" both match; no field pair joins into a hit.
    assert_eq!(names("myeditor"), ["MyEditor", "MyEditor Pro"]);
    assert_eq!(catalog.search("dolphinfirefox"), Vec::new());
    assert_eq!(catalog.search("   ").len(), catalog.entries().len());
}

#[test]
fn dolphin_launch_sets_the_kde_platform_theme_and_other_apps_stay_untouched() {
    let mut dolphin = Command::new("dolphin");
    configure_kde_theme(&mut dolphin, "dolphin", None);
    let envs: std::collections::BTreeMap<_, _> = dolphin
        .get_envs()
        .map(|(key, value)| {
            (
                key.to_string_lossy().into_owned(),
                value.map(|value| value.to_string_lossy().into_owned()),
            )
        })
        .collect();
    assert_eq!(
        envs.get("XDG_CURRENT_DESKTOP").and_then(Option::as_deref),
        Some("KDE")
    );
    assert_eq!(
        envs.get("KDE_SESSION_VERSION").and_then(Option::as_deref),
        Some("6")
    );
    assert_eq!(
        envs.get("QT_QPA_PLATFORMTHEME").and_then(Option::as_deref),
        Some("KDE")
    );
    assert!(envs.contains_key("KDE_FULL_SESSION"));

    let mut konsole = Command::new("konsole");
    configure_kde_theme(
        &mut konsole,
        "/usr/bin/konsole",
        Some(&DesktopAppId::new("konsole.desktop")),
    );
    assert_eq!(konsole.get_envs().count(), 0);
}

#[test]
fn identity_matches_dolphin_by_startup_wm_class() {
    let catalog = identity_catalog();
    let found = catalog
        .find_by_window_identity(&WindowApplicationIdentity::new(
            "dolphin", "Dolphin", "dolphin",
        ))
        .unwrap();
    assert_eq!(found.id.as_str(), "org.kde.dolphin.desktop");
    assert!(is_dolphin_application("/usr/bin/dolphin", None));
    assert!(is_dolphin_application(
        "/usr/libexec/other",
        Some(&found.id)
    ));
    assert!(!is_dolphin_application(
        "/usr/bin/konsole",
        Some(&DesktopAppId::new("konsole.desktop"))
    ));
    assert_eq!(found.application.id, found.id);
    assert_eq!(
        catalog
            .all()
            .into_iter()
            .find(|application| application.name == "Dolphin")
            .unwrap()
            .id,
        found.id
    );
}

#[test]
fn window_app_id_canonicalises_a_bare_class_to_the_desktop_entry() {
    let catalog = identity_catalog();
    // A Wayland app_id is one class token: it resolves to the entry the launcher pins, as X11 does.
    assert_eq!(
        catalog.window_app_id("", "dolphin"),
        "org.kde.dolphin.desktop"
    );
    assert_eq!(
        catalog.window_app_id("", "Dolphin"),
        "org.kde.dolphin.desktop"
    );
    // Without a match the id is the lowercased class; a blank class is `unknown`.
    assert_eq!(catalog.window_app_id("", "Unlisted.App"), "unlisted.app");
    assert_eq!(catalog.window_app_id("", "  "), "unknown");
}

#[test]
fn identity_matches_firefox_by_exec_basename() {
    let catalog = identity_catalog();
    let found = catalog
        .find_by_window_identity(&WindowApplicationIdentity::new("", "", "firefox"))
        .unwrap();
    assert_eq!(found.id.as_str(), "firefox.desktop");
}

#[test]
fn identity_matches_prism_launcher_startup_wm_class() {
    let catalog = identity_catalog();
    let found = catalog
        .find_by_window_identity(&WindowApplicationIdentity::new(
            "PrismLauncher",
            "prismlauncher",
            "prismlauncher",
        ))
        .unwrap();
    assert_eq!(found.id.as_str(), "org.prismlauncher.PrismLauncher.desktop");
}

#[test]
fn identity_matches_class_and_desktop_file_stem() {
    let catalog = identity_catalog();
    let by_class = catalog
        .find_by_window_identity(&WindowApplicationIdentity::new("", "DOLPHIN", ""))
        .unwrap();
    let by_stem = catalog
        .find_by_window_identity(&WindowApplicationIdentity::new("", "", "org.kde.dolphin"))
        .unwrap();
    assert_eq!(by_class.id.as_str(), "org.kde.dolphin.desktop");
    assert_eq!(by_stem.id.as_str(), "org.kde.dolphin.desktop");
    assert_eq!(by_stem.application.id, by_stem.id);
}

#[test]
fn identity_matches_wm_class_instance() {
    let catalog = identity_catalog();
    let found = catalog
        .find_by_window_identity(&WindowApplicationIdentity::new("PrismLauncher", "", ""))
        .unwrap();
    assert_eq!(found.id.as_str(), "org.prismlauncher.PrismLauncher.desktop");
    assert_eq!(found.application.id, found.id);
}

#[test]
fn identity_prefers_startup_wm_class_over_id_stem() {
    let catalog = identity_catalog();
    // wm_class "dolphin" must not fuzzy-match another nearby id stem.
    let found = catalog
        .find_by_window_identity(&WindowApplicationIdentity::new("", "DOLPHIN", ""))
        .unwrap();
    assert_eq!(found.id.as_str(), "org.kde.dolphin.desktop");
}

#[test]
fn identity_near_collision_names_stay_exact() {
    let catalog = identity_catalog();
    let plain = catalog
        .find_by_window_identity(&WindowApplicationIdentity::new("", "", "myeditor"))
        .unwrap();
    let pro = catalog
        .find_by_window_identity(&WindowApplicationIdentity::new("", "", "myeditor-pro"))
        .unwrap();
    assert_eq!(plain.id.as_str(), "myeditor.desktop");
    assert_eq!(pro.id.as_str(), "myeditor-pro.desktop");
    // Substring must not match: "myedit" is not an exact stem/basename.
    assert!(
        catalog
            .find_by_window_identity(&WindowApplicationIdentity::new("", "", "myedit"))
            .is_none()
    );
    assert!(
        catalog
            .find_by_window_identity(&WindowApplicationIdentity::new("", "", ""))
            .is_none()
    );
}

#[test]
fn identity_rejects_ambiguous_reverse_dns_last_segment() {
    let mut catalog = identity_catalog();
    for id in ["org.a.foo.desktop", "org.b.foo.desktop"] {
        catalog.applications.push(DesktopEntry {
            id: DesktopAppId::new(id),
            application: DesktopApplication {
                id: DesktopAppId::new(id),
                name: "Foo".into(),
                generic_name: String::new(),
                comment: String::new(),
                startup_wm_class: String::new(),
                argv: vec!["foo".into()],
                keywords: Vec::new(),
                icon_name: String::new(),
                categories: Vec::new(),
            },
            path: PathBuf::from(format!("/tmp/{id}")),
            working_dir: None,
            exec: "foo".into(),
            startup_notify: None,
            terminal: false,
            no_display: false,
            base_name: None,
        });
    }
    catalog.rebuild_indexes();
    assert!(
        catalog
            .find_by_window_identity(&WindowApplicationIdentity::new("", "foo", ""))
            .is_none()
    );
    assert_eq!(
        catalog
            .find_by_window_identity(&WindowApplicationIdentity::new("", "org.a.foo", ""))
            .unwrap()
            .id
            .as_str(),
        "org.a.foo.desktop"
    );
}

#[test]
fn identity_matches_snap_and_flatpak_ids_and_resolves_launch_aliases() {
    let mut catalog = identity_catalog();
    for (id, argv) in [
        ("gimp_gimp.desktop", vec!["/usr/bin/snap", "run", "gimp"]),
        (
            "org.mozilla.Thunderbird.desktop",
            vec![
                "/usr/bin/flatpak",
                "run",
                "--branch=stable",
                "org.mozilla.Thunderbird",
            ],
        ),
    ] {
        catalog.applications.push(DesktopEntry {
            id: DesktopAppId::new(id),
            application: DesktopApplication {
                id: DesktopAppId::new(id),
                name: id.into(),
                generic_name: String::new(),
                comment: String::new(),
                startup_wm_class: String::new(),
                argv: argv.into_iter().map(str::to_owned).collect(),
                keywords: Vec::new(),
                icon_name: String::new(),
                categories: Vec::new(),
            },
            path: PathBuf::from(format!("/tmp/{id}")),
            working_dir: None,
            exec: String::new(),
            startup_notify: None,
            terminal: false,
            no_display: false,
            base_name: None,
        });
    }
    catalog.rebuild_indexes();
    assert_eq!(
        catalog
            .find_by_window_identity(&WindowApplicationIdentity::new("gimp", "", ""))
            .unwrap()
            .id
            .as_str(),
        "gimp_gimp.desktop"
    );
    assert_eq!(
        catalog
            .find_by_window_identity(&WindowApplicationIdentity::new("", "Thunderbird", ""))
            .unwrap()
            .id
            .as_str(),
        "org.mozilla.Thunderbird.desktop"
    );
    assert_eq!(
        catalog
            .find(&DesktopAppId::new("Firefox"))
            .unwrap()
            .id
            .as_str(),
        "firefox.desktop"
    );
    assert_eq!(
        catalog
            .find(&DesktopAppId::new("org.mozilla.Thunderbird"))
            .unwrap()
            .id
            .as_str(),
        "org.mozilla.Thunderbird.desktop"
    );
}

#[test]
fn locale_preference_orders_language_then_lc_messages_then_lang() {
    let env = |name: &str| match name {
        "LANGUAGE" => Some("de_DE:fr".to_owned()),
        "LC_MESSAGES" => Some("it_IT.UTF-8".to_owned()),
        "LANG" => Some("en_US.UTF-8".to_owned()),
        _ => None,
    };
    assert_eq!(
        locale_preference_from_env(&env),
        vec!["de_DE", "fr", "it_IT.UTF-8"]
    );
    let c_locale = |name: &str| (name == "LANG").then(|| "C".to_owned());
    assert_eq!(locale_preference_from_env(&c_locale), Vec::<String>::new());
}

#[test]
fn localized_key_candidates_degrade_from_modifier_and_territory() {
    assert_eq!(
        localized_key_candidates("sr_RS.UTF-8@latin"),
        vec!["sr_RS@latin", "sr_RS", "sr@latin", "sr"]
    );
    assert_eq!(localized_key_candidates("fr_FR"), vec!["fr_FR", "fr"]);
    assert_eq!(localized_key_candidates(""), Vec::<String>::new());
}

#[test]
fn desktop_details_pick_localized_name_and_comment_without_exec() {
    let dir = std::env::temp_dir().join(format!("flamewm-details-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("mkdir");
    let path = dir.join("sample.desktop");
    fs::write(
        &path,
        "[Desktop Entry]\nType=Application\nName=Files\nName[de]=Dateien\nComment=Browse\nComment[de_DE]=Durchsuchen\nExec=/bin/false %U\nIcon=folder\n",
    )
    .expect("write");
    // Name resolution depends on the process env; the pure selector is asserted directly.
    let labels = desktop_entry_labels(
        "[Desktop Entry]\nName=Files\nName[de]=Dateien\nComment[de_DE]=Durchsuchen\n",
        "Name",
    );
    let locales = vec!["de_DE".to_owned()];
    assert_eq!(
        select_localized(&labels, "Name", &locales).as_deref(),
        Some("Dateien")
    );
    assert_eq!(
        select_localized(&labels, "Name", &[]).as_deref(),
        Some("Files")
    );
    let text = fs::read_to_string(&path).expect("read");
    let details = parse_desktop_details_with_locales(&text, &locales);
    assert_eq!(details.name, "Dateien");
    assert_eq!(details.comment, "Durchsuchen");
    assert_eq!(details.exec, "/bin/false %U");
    assert_eq!(details.icon, "folder");
    let english = parse_desktop_details_with_locales(&text, &[]);
    assert_eq!(english.name, "Files");
    assert_eq!(english.comment, "Browse");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn mime_cache_key_keeps_bare_names_apart_from_extensions() {
    use std::ffi::OsStr;
    assert_eq!(mime_cache_key(OsStr::new("/a/Notes.TXT")), "txt");
    assert_eq!(mime_cache_key(OsStr::new("/b/notes.txt")), "txt");
    assert_eq!(mime_cache_key(OsStr::new("/a/Makefile")), "/Makefile");
    assert_eq!(mime_cache_key(OsStr::new("/a/.bashrc")), "/.bashrc");
    assert_eq!(mime_cache_key(OsStr::new("/a/txt")), "/txt");
    assert_ne!(
        mime_cache_key(OsStr::new("/a/txt")),
        mime_cache_key(OsStr::new("/a/x.txt"))
    );
}

#[test]
fn mime_cache_key_keeps_compound_suffixes_apart_from_their_last_part() {
    use std::ffi::OsStr;
    assert_eq!(mime_cache_key(OsStr::new("/a/backup.tar.gz")), "tar.gz");
    assert_eq!(mime_cache_key(OsStr::new("/b/Notes.TAR.GZ")), "tar.gz");
    assert_eq!(mime_cache_key(OsStr::new("/b/notes.gz")), "gz");
    assert_eq!(mime_cache_key(OsStr::new("/a/.tar.gz")), "/.tar.gz");
    assert_ne!(
        mime_cache_key(OsStr::new("/a/backup.tar.gz")),
        mime_cache_key(OsStr::new("/b/notes.gz"))
    );
}

#[test]
fn mime_cache_key_shares_one_entry_for_numbered_and_dated_names() {
    use std::ffi::OsStr;
    assert_eq!(
        mime_cache_key(OsStr::new("/a/scan.0001.jpg")),
        mime_cache_key(OsStr::new("/a/scan.0002.jpg"))
    );
    assert_eq!(mime_cache_key(OsStr::new("/a/scan.0001.jpg")), "jpg");
    assert_eq!(mime_cache_key(OsStr::new("/a/report.final.pdf")), "pdf");
    assert_eq!(
        mime_cache_key(OsStr::new("/a/backup.2026.12.22.tar.gz")),
        "tar.gz"
    );
}
