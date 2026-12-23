use super::*;
use flamewm_session_core::{
    Keyring, ProcessPlan, ProcessSupervisorPolicy, SessionRole, SupervisorPolicy,
};
use std::collections::BTreeMap;
use std::os::unix::net::UnixStream;
use std::os::unix::process::ExitStatusExt;
use std::process::{Command, ExitStatus, Output};

#[test]
fn successful_wm_exit_stops_session_without_restarting_it() {
    assert!(clean_wm_exit(0, ExitStatus::from_raw(0)));
    assert!(!clean_wm_exit(0, ExitStatus::from_raw(1 << 8)));
    assert!(!clean_wm_exit(1, ExitStatus::from_raw(0)));
}

#[test]
fn logout_cleanup_reaps_only_managed_children_without_restart() {
    keep_wakeup_pipe_open();
    let make_plan = |role| ProcessPlan {
        role,
        program: if role == SessionRole::WindowManager {
            "/bin/true"
        } else {
            "/bin/sleep"
        }
        .into(),
        arguments: if role == SessionRole::WindowManager {
            Vec::new()
        } else {
            vec!["30".into()]
        },
        environment: BTreeMap::new(),
        required: true,
    };
    let wm_plan = make_plan(SessionRole::WindowManager);
    let mut wm_child = Command::new(&wm_plan.program).spawn().unwrap();
    let wm_pid = wm_child.id();
    let wm_status = wm_child.wait().unwrap();
    assert!(clean_wm_exit(0, wm_status));
    let wm = Running {
        plan: wm_plan,
        child: wm_child,
        supervisor: ProcessSupervisorPolicy::new(SupervisorPolicy {
            graceful_stop_ms: 5,
            ..SupervisorPolicy::default()
        }),
        retired: false,
    };
    let desktop_plan = make_plan(SessionRole::Desktop);
    let desktop_child = Command::new(&desktop_plan.program)
        .args(&desktop_plan.arguments)
        .spawn()
        .unwrap();
    let desktop_pid = desktop_child.id();
    let desktop = Running {
        plan: desktop_plan,
        child: desktop_child,
        supervisor: ProcessSupervisorPolicy::new(SupervisorPolicy {
            graceful_stop_ms: 5,
            ..SupervisorPolicy::default()
        }),
        retired: false,
    };
    let mut children = vec![wm, desktop];
    let managed_pids = [wm_pid, desktop_pid];
    let mut unrelated = Command::new("/bin/sleep").arg("30").spawn().unwrap();

    let cleanup = stop_all(&mut children);
    let unrelated_status = unrelated.try_wait().unwrap();
    let _ = unrelated.kill();
    let _ = unrelated.wait();

    assert!(cleanup.is_ok(), "managed child cleanup failed: {cleanup:?}");
    assert!(children.is_empty(), "supervisor retained managed children");
    assert!(
        managed_pids
            .iter()
            .all(|pid| !std::path::Path::new(&format!("/proc/{pid}")).exists()),
        "managed child remained alive"
    );
    assert!(
        unrelated_status.is_none(),
        "cleanup affected an unrelated process"
    );
}

#[test]
fn activation_never_publishes_kde_identity_and_keeps_session_owned_values() {
    let live = BTreeMap::from([
        ("DISPLAY".to_owned(), ":0".to_owned()),
        ("XDG_CURRENT_DESKTOP".to_owned(), "FlameWM".to_owned()),
        ("XAUTHORITY".to_owned(), String::new()),
        ("KDE_SESSION_VERSION".to_owned(), "6".to_owned()),
    ]);
    let inherited = BTreeMap::from([
        ("XDG_CURRENT_DESKTOP".to_owned(), "KDE".to_owned()),
        ("KDE_FULL_SESSION".to_owned(), "true".to_owned()),
        ("KDE_SESSION_VERSION".to_owned(), "5".to_owned()),
        ("KDE_SESSION_UID".to_owned(), "1000".to_owned()),
        (
            "PAM_KWALLET5_LOGIN".to_owned(),
            "/private/socket".to_owned(),
        ),
    ]);
    let args = activation_assignments(&live, &inherited);
    assert!(args.contains(&"DISPLAY=:0".to_owned()));
    assert!(args.contains(&"XDG_CURRENT_DESKTOP=FlameWM".to_owned()));
    assert!(!args.iter().any(|arg| arg.starts_with("KDE_")));
    assert!(!args.contains(&"XAUTHORITY=".to_owned()));
    assert!(!args.iter().any(|arg| arg.contains("PAM_KWALLET5_LOGIN")));
    let generic = BTreeMap::from([("XDG_CURRENT_DESKTOP".to_owned(), "FlameWM".to_owned())]);
    let selected = activation_assignments(&generic, &inherited);
    assert!(!selected.iter().any(|arg| arg.starts_with("KDE_")));
    assert!(selected.contains(&"XDG_CURRENT_DESKTOP=FlameWM".to_owned()));
}

#[test]
fn keyring_start_stdout_reaches_children_and_activation_assignments() {
    let mut start_called = false;
    let keyring_environment = start_session_keyring_with(Keyring::GnomeKeyring, || {
        start_called = true;
        Ok(Output {
            status: ExitStatus::from_raw(0),
            stdout: b"GNOME_KEYRING_CONTROL=/run/user/1000/keyring\nGPG_AGENT_INFO=/run/user/1000/keyring/gpg:0:1\nSSH_AUTH_SOCK=/run/user/1000/keyring/ssh\nSSH_AGENT_PID=1234\n".to_vec(),
            stderr: Vec::new(),
        })
    });
    assert!(start_called);
    let make_plan = |role| ProcessPlan {
        role,
        program: "/bin/true".into(),
        arguments: Vec::new(),
        environment: BTreeMap::new(),
        required: true,
    };
    let mut processes = [
        make_plan(SessionRole::WindowManager),
        make_plan(SessionRole::Desktop),
        make_plan(SessionRole::Shell),
    ];

    add_keyring_environment(&mut processes, &keyring_environment);

    for process in &processes {
        assert_eq!(process.environment, keyring_environment);
    }
    let activation = activation_assignments(&processes[0].environment, &BTreeMap::new());
    assert!(activation.contains(&"GNOME_KEYRING_CONTROL=/run/user/1000/keyring".to_owned()));
    assert!(activation.contains(&"GPG_AGENT_INFO=/run/user/1000/keyring/gpg:0:1".to_owned()));
    assert!(activation.contains(&"SSH_AUTH_SOCK=/run/user/1000/keyring/ssh".to_owned()));
    assert!(activation.contains(&"SSH_AGENT_PID=1234".to_owned()));
}

#[test]
fn session_child_environment_removes_inherited_kde_markers_but_keeps_explicit_app_env() {
    let inherited = BTreeMap::from([
        ("KDE_FULL_SESSION".to_owned(), "true".to_owned()),
        ("KDE_SESSION_VERSION".to_owned(), "5".to_owned()),
        ("KDE_SESSION_UID".to_owned(), "1000".to_owned()),
    ]);
    let planned = BTreeMap::from([
        ("KDE_SESSION_VERSION".to_owned(), "6".to_owned()),
        ("FLAMEWM_TEST_ENV".to_owned(), "session".to_owned()),
    ]);
    let mut command = Command::new("/bin/sh");
    command.args([
        "-c",
        "printf '%s|%s|%s|%s' \"${KDE_FULL_SESSION:-<unset>}\" \"${KDE_SESSION_VERSION:-<unset>}\" \"${KDE_SESSION_UID:-<unset>}\" \"$FLAMEWM_TEST_ENV\"",
    ]);
    command.envs(&inherited);
    apply_session_environment(&mut command, &planned);
    let output = command.output().unwrap();
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "<unset>|6|<unset>|session"
    );

    let mut compatibility = planned;
    clear_kde_session_identity(&mut compatibility);
    assert!(!compatibility.contains_key("KDE_FULL_SESSION"));
    assert!(!compatibility.contains_key("KDE_SESSION_VERSION"));
    assert!(!compatibility.contains_key("KDE_SESSION_UID"));
    assert_eq!(
        compatibility.get("FLAMEWM_TEST_ENV").map(String::as_str),
        Some("session")
    );
}

#[test]
fn keyring_identity_reaches_every_child_and_the_activation_environment() {
    let make_plan = |role| ProcessPlan {
        role,
        program: "/bin/true".into(),
        arguments: Vec::new(),
        environment: BTreeMap::new(),
        required: true,
    };
    let mut processes = [
        make_plan(SessionRole::WindowManager),
        make_plan(SessionRole::Desktop),
        make_plan(SessionRole::Shell),
    ];
    add_keyring_identity(&mut processes, Keyring::KWallet("6"));
    for process in &processes {
        assert_eq!(
            process
                .environment
                .get("XDG_CURRENT_DESKTOP")
                .map(String::as_str),
            Some("FlameWM:KDE")
        );
        assert_eq!(
            process
                .environment
                .get("KDE_SESSION_VERSION")
                .map(String::as_str),
            Some("6")
        );
        assert_eq!(
            process
                .environment
                .get("KDE_FULL_SESSION")
                .map(String::as_str),
            Some("true")
        );
    }
    let activation = activation_assignments(&processes[0].environment, &BTreeMap::new());
    assert!(activation.contains(&"XDG_CURRENT_DESKTOP=FlameWM:KDE".to_owned()));
    assert!(activation.contains(&"KDE_SESSION_VERSION=6".to_owned()));
    assert!(activation.contains(&"KDE_FULL_SESSION=true".to_owned()));

    let mut processes = [make_plan(SessionRole::Shell)];
    add_keyring_identity(&mut processes, Keyring::GnomeKeyring);
    assert_eq!(
        processes[0]
            .environment
            .get("XDG_CURRENT_DESKTOP")
            .map(String::as_str),
        Some("FlameWM:GNOME")
    );
    assert!(!processes[0].environment.contains_key("KDE_SESSION_VERSION"));
    let activation = activation_assignments(&processes[0].environment, &BTreeMap::new());
    assert!(activation.contains(&"XDG_CURRENT_DESKTOP=FlameWM:GNOME".to_owned()));
    assert!(!activation.iter().any(|arg| arg.starts_with("KDE_")));
}

#[test]
fn activation_never_leaks_inherited_kde_identity_without_the_selected_keyring() {
    let environment = BTreeMap::from([("XDG_CURRENT_DESKTOP".to_owned(), "FlameWM".to_owned())]);
    let inherited = BTreeMap::from([
        ("KDE_FULL_SESSION".to_owned(), "true".to_owned()),
        ("KDE_SESSION_VERSION".to_owned(), "5".to_owned()),
    ]);
    let activation = activation_assignments(&environment, &inherited);
    assert!(!activation.iter().any(|arg| arg.starts_with("KDE_")));
}

#[test]
fn explicit_brave_wallet_selection_survives_until_compatibility_setup() {
    let existing = BTreeMap::from([(
        "FLAMEWM_BRAVE_PASSWORD_STORE".to_owned(),
        "kwallet5".to_owned(),
    )]);
    let mut processes = [ProcessPlan {
        role: SessionRole::WindowManager,
        program: "/bin/true".into(),
        arguments: Vec::new(),
        environment: BTreeMap::new(),
        required: true,
    }];

    add_app_compatibility_environment(&mut processes, &existing);
    assert_eq!(
        processes[0]
            .environment
            .get("FLAMEWM_BRAVE_PASSWORD_STORE")
            .map(String::as_str),
        Some("kwallet5")
    );
    assert!(!processes[0].environment.contains_key("KDE_SESSION_VERSION"));
    clear_kde_session_identity(&mut processes[0].environment);
    assert!(!processes[0].environment.contains_key("KDE_SESSION_VERSION"));
}

#[test]
fn inherited_kde_identity_does_not_select_a_brave_backend() {
    let existing = BTreeMap::from([
        ("XDG_CURRENT_DESKTOP".to_owned(), "KDE".to_owned()),
        ("KDE_SESSION_VERSION".to_owned(), "6".to_owned()),
    ]);
    let mut processes = [ProcessPlan {
        role: SessionRole::WindowManager,
        program: "/bin/true".into(),
        arguments: Vec::new(),
        environment: BTreeMap::new(),
        required: true,
    }];
    add_app_compatibility_environment(&mut processes, &existing);
    assert!(
        !processes[0]
            .environment
            .contains_key("FLAMEWM_BRAVE_PASSWORD_STORE")
    );
    assert!(!processes[0].environment.contains_key("KDE_SESSION_VERSION"));
}

#[test]
fn activation_snapshot_restores_only_touched_systemd_keys() {
    let keys = vec![
        "DISPLAY".to_owned(),
        "GNOME_KEYRING_CONTROL".to_owned(),
        "GPG_AGENT_INFO".to_owned(),
        "SSH_AUTH_SOCK".to_owned(),
        "SSH_AGENT_PID".to_owned(),
    ];
    let mut snapshot = ActivationEnvironmentSnapshot::from_show_environment(
        keys.clone(),
        "DISPLAY=:8\nKDE_FULL_SESSION=true\nKDE_SESSION_VERSION=5\nGNOME_KEYRING_CONTROL=/run/user/1000/old-keyring\nGPG_AGENT_INFO=/run/user/1000/old-keyring/gpg:321:1\nSSH_AUTH_SOCK=/run/user/1000/old-keyring/ssh\nSSH_AGENT_PID=9876\nUNRELATED=value\n",
    );
    snapshot.restored = true;
    assert_eq!(snapshot.keys, keys);
    assert_eq!(
        snapshot.previous,
        vec![
            "DISPLAY=:8".to_owned(),
            "GNOME_KEYRING_CONTROL=/run/user/1000/old-keyring".to_owned(),
            "GPG_AGENT_INFO=/run/user/1000/old-keyring/gpg:321:1".to_owned(),
            "SSH_AUTH_SOCK=/run/user/1000/old-keyring/ssh".to_owned(),
            "SSH_AGENT_PID=9876".to_owned()
        ]
    );
    assert_eq!(
        snapshot.dbus_restore_assignments(),
        vec![
            "DISPLAY=:8".to_owned(),
            "GNOME_KEYRING_CONTROL=/run/user/1000/old-keyring".to_owned(),
            "GPG_AGENT_INFO=/run/user/1000/old-keyring/gpg:321:1".to_owned(),
            "SSH_AUTH_SOCK=/run/user/1000/old-keyring/ssh".to_owned(),
            "SSH_AGENT_PID=9876".to_owned()
        ]
    );
    let args = snapshot.busctl_arguments();
    assert_eq!(args[5], "UnsetAndSetEnvironment");
    assert_eq!(args[6], "asas");
    assert_eq!(args[7], "5");
    assert_eq!(args[13], "5");
    assert!(!args.iter().any(|arg| arg.starts_with("KDE_")));
    assert!(!args.contains(&"UNRELATED=value".to_owned()));
}

#[test]
fn activation_restore_never_writes_empty_values() {
    let snapshot = ActivationEnvironmentSnapshot::from_show_environment(
        vec!["DISPLAY".to_owned(), "XAUTHORITY".to_owned()],
        "DISPLAY=:8\nXAUTHORITY=\n",
    );
    assert_eq!(
        snapshot.dbus_restore_assignments(),
        vec!["DISPLAY=:8".to_owned()]
    );
    let args = snapshot.busctl_arguments();
    assert!(args.contains(&"XAUTHORITY".to_owned()));
    assert!(!args.contains(&"XAUTHORITY=".to_owned()));
}

#[test]
fn activation_snapshot_returns_mocked_restore_failure_and_attempts_both_backends() {
    let mut snapshot = ActivationEnvironmentSnapshot::from_show_environment(
        vec!["DISPLAY".to_owned()],
        "DISPLAY=:8\n",
    );
    let mut restored_programs = Vec::new();

    let result = snapshot.restore_with(|program, _arguments| {
        restored_programs.push(program.to_owned());
        if program == "dbus-update-activation-environment" {
            Err("fixture failure".to_owned())
        } else {
            Ok(())
        }
    });

    assert_eq!(
        result,
        Err("D-Bus restore failed: fixture failure".to_owned())
    );
    assert_eq!(
        restored_programs,
        vec![
            "dbus-update-activation-environment".to_owned(),
            "busctl".to_owned()
        ]
    );
}

#[test]
fn activation_restore_failure_fails_success_and_preserves_session_failure() {
    let restore_failure = Err("D-Bus restore failed".to_owned());
    assert_eq!(
        combine_activation_restore_result(Ok(()), restore_failure.clone()),
        Err("activation environment restore failed: D-Bus restore failed".to_owned())
    );
    assert_eq!(
        combine_activation_restore_result(Err("session failed".to_owned()), restore_failure),
        Err(
            "session failed; activation environment restore failed: D-Bus restore failed"
                .to_owned()
        )
    );
}

#[test]
fn activation_snapshot_keys_come_only_from_published_assignments() {
    let assignments = vec![
        "DISPLAY=:0".to_owned(),
        "KDE_SESSION_VERSION=".to_owned(),
        "DISPLAY=:1".to_owned(),
    ];
    assert_eq!(
        activation_assignment_keys(&assignments),
        vec!["DISPLAY".to_owned(), "KDE_SESSION_VERSION".to_owned()]
    );
}

#[test]
fn scan_exits_reports_every_exited_child_before_blocking() {
    let mixed = scan_exits(3, |index| {
        Ok(if index == 1 { None } else { Some(index as i32) })
    })
    .unwrap();
    assert_eq!(mixed, vec![(2, 2), (0, 0)]);
    let both = scan_exits(2, |index| Ok(Some(index as i32))).unwrap();
    assert_eq!(both, vec![(1, 1), (0, 0)]);
    assert_eq!(
        scan_exits(2, |_| Ok::<Option<i32>, String>(None)).unwrap(),
        [] as [(usize, i32); 0]
    );
    assert_eq!(
        scan_exits(2, |_| Err::<Option<i32>, _>("poll".to_owned())),
        Err("poll".to_owned())
    );
}

#[test]
fn clean_wm_exit_is_handled_before_a_dependent_exit_in_the_same_pass() {
    let crash = ExitStatus::from_raw(1 << 8);
    let clean = ExitStatus::from_raw(0);
    // Scan order is descending index, so the shell and desktop are listed before the WM.
    assert_eq!(
        next_handled_exit(&[(2, crash), (1, crash), (0, clean)]),
        Some((0, clean))
    );
    assert_eq!(
        next_handled_exit(&[(2, crash), (0, crash)]),
        Some((2, crash))
    );
    assert_eq!(next_handled_exit(&[(1, clean)]), Some((1, clean)));
    assert_eq!(next_handled_exit(&[]), None);
}

#[test]
fn allocator_tuning_fills_only_unset_keys() {
    let all = allocator_tuning_defaults(|_| false);
    assert_eq!(
        all,
        vec![
            ("MALLOC_ARENA_MAX", "2"),
            ("MALLOC_TRIM_THRESHOLD_", "131072"),
            ("MALLOC_MMAP_THRESHOLD_", "131072"),
        ]
    );
    let user_arena = allocator_tuning_defaults(|key| key == "MALLOC_ARENA_MAX");
    assert_eq!(user_arena.len(), 2);
    assert!(user_arena.iter().all(|(key, _)| *key != "MALLOC_ARENA_MAX"));
    assert_eq!(allocator_tuning_defaults(|_| true), [] as [(&str, &str); 0]);
}

#[test]
fn supporting_wm_check_requires_matching_nonzero_self_reference() {
    assert!(supporting_wm_check_is_valid(Some(42), Some(42)));
    assert!(!supporting_wm_check_is_valid(None, Some(42)));
    assert!(!supporting_wm_check_is_valid(Some(42), None));
    assert!(!supporting_wm_check_is_valid(Some(42), Some(43)));
    assert!(!supporting_wm_check_is_valid(Some(0), Some(0)));
}

fn running_test_child(program: &str, arguments: &[&str]) -> Running {
    Running {
        plan: ProcessPlan {
            role: SessionRole::Desktop,
            program: PathBuf::from(program),
            arguments: arguments
                .iter()
                .map(|argument| (*argument).to_owned())
                .collect(),
            environment: BTreeMap::new(),
            required: false,
        },
        child: Command::new(program)
            .args(arguments)
            .spawn()
            .expect("spawn test child"),
        supervisor: ProcessSupervisorPolicy::default(),
        retired: false,
    }
}

/// Installs the process-wide wakeup pipe and keeps its writer open for the whole test binary.
/// A reader whose writer was dropped reports EOF to whichever test supervises next.
fn keep_wakeup_pipe_open() {
    static WRITER: std::sync::OnceLock<UnixStream> = std::sync::OnceLock::new();
    let (reader, writer) = UnixStream::pair().unwrap();
    let _ = WAKEUP.set(reader);
    let _ = WRITER.set(writer);
}

fn test_plan(role: SessionRole, program: &str, arguments: &[&str]) -> ProcessPlan {
    ProcessPlan {
        role,
        program: PathBuf::from(program),
        arguments: arguments
            .iter()
            .map(|argument| (*argument).to_owned())
            .collect(),
        environment: BTreeMap::new(),
        required: false,
    }
}

#[test]
fn exited_desktop_replacement_drops_its_slot_and_the_session_keeps_running() {
    keep_wakeup_pipe_open();
    let parent = getppid().expect("test process has a parent");
    let wm_plan = test_plan(SessionRole::WindowManager, "/bin/sh", &["-c", "sleep 0.5"]);
    let desktop_plan = test_plan(SessionRole::Desktop, "/bin/false", &[]);
    let wm = spawn(wm_plan.clone()).expect("spawn window manager");
    let mut desktop = spawn_replacement(desktop_plan.clone()).expect("spawn replacement");
    desktop.child.wait().expect("wait for replacement exit");
    let desktop_pid = desktop.child.id();
    let mut children = vec![wm, desktop];
    let role_plans = [wm_plan, desktop_plan];
    let result = supervise(
        &mut children,
        parent,
        &role_plans,
        &AtomicBool::new(false),
        None,
    );
    // The session ends with the window manager, so the replacement's exit must not end it early.
    assert!(
        children[0].child.try_wait().expect("try_wait").is_some(),
        "session returned before the window manager exited"
    );
    assert!(result.is_ok(), "supervise failed: {result:?}");
    assert!(
        children[1].retired,
        "the replacement's slot was not dropped"
    );
    assert_eq!(
        children[1].child.id(),
        desktop_pid,
        "the replacement must not be respawned"
    );
    let cleanup = stop_all(&mut children);
    assert!(cleanup.is_ok(), "cleanup failed: {cleanup:?}");
}

#[test]
fn failed_respawn_fallback_keeps_its_spent_budget_and_never_restarts_the_original() {
    keep_wakeup_pipe_open();
    let parent = getppid().expect("test process has a parent");
    let wm_plan = test_plan(SessionRole::WindowManager, "/bin/sh", &["-c", "sleep 0.5"]);
    // The original desktop crashes once, then its plan cannot be respawned.
    let mut desktop = spawn(test_plan(SessionRole::Desktop, "/bin/false", &[])).expect("spawn");
    desktop.supervisor = ProcessSupervisorPolicy::new(SupervisorPolicy {
        initial_backoff_ms: 1,
        maximum_backoff_ms: 1,
        graceful_stop_ms: 5,
        ..SupervisorPolicy::default()
    });
    desktop.child.wait().expect("wait for desktop crash");
    let role_plans = [
        wm_plan.clone(),
        test_plan(
            SessionRole::Desktop,
            "/nonexistent/flamewm-test-desktop",
            &[],
        ),
        test_plan(SessionRole::Shell, "/bin/sleep", &["30"]),
    ];
    let mut children = vec![spawn(wm_plan).expect("spawn window manager"), desktop];
    let result = supervise(
        &mut children,
        parent,
        &role_plans,
        &AtomicBool::new(false),
        None,
    );
    let fallback_spent = children
        .get(1)
        .is_some_and(|child| child.supervisor.gave_up());
    let cleanup = stop_all(&mut children);
    assert!(result.is_ok(), "supervise failed: {result:?}");
    assert!(cleanup.is_ok(), "cleanup failed: {cleanup:?}");
    assert!(
        fallback_spent,
        "a fallback that replaced a failed respawn must keep its spent budget"
    );
}

#[test]
fn failed_reload_stop_does_not_disable_supervision() {
    let mut child = running_test_child("/bin/true", &[]);
    child.child.wait().unwrap();
    let result = stop_for_reload(&mut child, |child| {
        child.supervisor.request_stop();
        Err("injected stop failure".into())
    });
    assert!(result.is_err());
    assert!(matches!(
        child.supervisor.child_exited(ChildExit::Success),
        SupervisorDecision::RestartAfter(_)
    ));
}

#[test]
fn startup_grace_reports_an_exit_inside_the_window_as_a_supervised_exit() {
    let parent = getppid().expect("test process has a parent");
    let mut running = running_test_child("/bin/false", &[]);
    running.child.wait().expect("wait for /bin/false");
    // An exit in the window is data for the caller, not a supervisor error.
    let exit = startup_grace(&mut running, parent, &AtomicBool::new(false))
        .expect("exit inside the grace window must not abort the supervisor");
    assert!(exit.is_some_and(|reason| reason.contains("exited during startup")));
    // The restart path leaves the exit pending and relies on the next scan seeing it again.
    assert!(running.child.try_wait().expect("try_wait").is_some());
}

#[test]
fn shared_grace_deadline_already_passed_returns_at_once_for_a_live_child() {
    let parent = getppid().expect("test process has a parent");
    let mut running = running_test_child("/bin/sleep", &["30"]);
    let started = Instant::now();
    // A sibling spent the shared window: the live child is not waited for again.
    let exit = startup_grace_until(&mut running, parent, &AtomicBool::new(false), started)
        .expect("a passed deadline is not a supervisor error");
    assert!(exit.is_none());
    assert!(started.elapsed() < Duration::from_secs(5));
    let _ = running.child.kill();
    let _ = running.child.wait();
}

#[test]
fn stop_during_wm_readiness_is_a_shutdown_not_a_wm_failure() {
    let parent = getppid().expect("test process has a parent");
    let mut running = running_test_child("/bin/true", &[]);
    let error = wait_ready(&mut running, parent, &AtomicBool::new(true))
        .expect_err("a stop request must abort WM readiness");
    assert_eq!(error, SHUTDOWN_SIGNAL);
    let _ = running.child.wait();
}

#[test]
fn vanished_parent_during_wm_readiness_is_not_the_shutdown_error() {
    // This process is never its own parent, so it stands in for a parent that is gone.
    let gone_parent = Pid::from_raw(std::process::id() as i32).expect("own pid is nonzero");
    let mut running = running_test_child("/bin/true", &[]);
    let error = wait_ready(&mut running, gone_parent, &AtomicBool::new(false))
        .expect_err("a vanished parent must abort WM readiness");
    // The restart branches must not classify it as a WM failure. They ask `check_parent` again,
    // which reports the teardown without a stop request.
    assert_ne!(error, SHUTDOWN_SIGNAL);
    assert!(check_parent(gone_parent, &AtomicBool::new(false)).is_err());
    let _ = running.child.wait();
}

#[test]
fn control_bootstrap_backoff_doubles_from_100ms_to_a_one_second_cap() {
    let mut delay = CONTROL_BOOTSTRAP_INITIAL_BACKOFF;
    let mut waits = Vec::new();
    for _ in 0..6 {
        waits.push(delay.as_millis());
        delay = next_control_backoff(delay);
    }
    assert_eq!(waits, [100, 200, 400, 800, 1000, 1000]);
}

#[test]
fn fault_wm_exit_before_readiness_records_stage_cause_and_backoff() {
    let recovery = abort_recovery(
        SessionRole::WindowManager,
        "WindowManager at /bin/false exited before readiness: exit status 1",
        SupervisorDecision::RestartAfter(500),
        false,
        11,
    );
    assert_eq!(recovery.decision, SupervisorDecision::RestartAfter(500));
    assert_eq!(recovery.record.stage, "window manager");
    assert_eq!(recovery.record.code, FailureCode::SubsystemError);
    assert!(recovery.record.cause.contains("exited before readiness"));
    assert_eq!(recovery.record.blast_radius.still_works.len(), 0);
    assert_eq!(recovery.record.blast_radius.degraded, ["desktop", "shell"]);
    assert!(!recovery.record.fallback_taken);
    assert_eq!(recovery.record.timestamp, 11);
}

#[test]
fn fault_failed_respawn_records_fallback_taken_and_blast_radius() {
    let recovery = abort_recovery(
        SessionRole::Desktop,
        "spawn Desktop at /missing/desktop: No such file or directory",
        SupervisorDecision::GiveUp,
        true,
        12,
    );
    assert_eq!(recovery.decision, SupervisorDecision::GiveUp);
    assert_eq!(recovery.record.stage, "desktop");
    assert_eq!(recovery.record.code, FailureCode::RestartLimit);
    assert!(recovery.record.cause.contains("spawn Desktop"));
    assert_eq!(
        recovery.record.blast_radius.still_works,
        ["window manager", "shell"]
    );
    assert_eq!(recovery.record.blast_radius.degraded, ["desktop"]);
    assert!(recovery.record.fallback_taken);
}

#[test]
fn fault_repeated_crash_loop_gives_up_after_bounded_backoff() {
    let mut supervisor = ProcessSupervisorPolicy::new(SupervisorPolicy {
        maximum_restarts: 3,
        restart_window_ms: 1_000,
        initial_backoff_ms: 100,
        maximum_backoff_ms: 400,
        ..SupervisorPolicy::default()
    });
    let start = Instant::now();
    let mut delays = Vec::new();
    let decision = loop {
        let at = start + std::time::Duration::from_millis(delays.len() as u64 * 50);
        match supervisor.child_exited_at(ChildExit::ExitCode(1), at) {
            SupervisorDecision::RestartAfter(delay) => {
                assert!(delay <= 400, "backoff must stay bounded: {delay}");
                delays.push(delay);
            }
            other => break other,
        }
    };
    assert_eq!(decision, SupervisorDecision::GiveUp);
    assert_eq!(delays, [100, 200, 400]);
    let recovery = abort_recovery(
        SessionRole::WindowManager,
        "three crashes inside one window",
        decision,
        true,
        13,
    );
    assert_eq!(recovery.record.code, FailureCode::RestartLimit);
    assert!(recovery.record.fallback_taken);
    assert!(supervisor.gave_up());
    assert_eq!(supervisor.restarts(), 3);
}

#[test]
fn output_bounded_returns_output_of_a_fast_command() {
    let output = output_bounded(Command::new("echo").arg("ready"), Duration::from_secs(5))
        .expect("echo must run");
    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "ready");
}

#[test]
fn output_bounded_kills_a_wedged_command_at_the_deadline() {
    let started = Instant::now();
    let error = output_bounded(Command::new("sleep").arg("30"), Duration::from_millis(300))
        .expect_err("a command that outlives the limit must time out");
    assert_eq!(error.kind(), ErrorKind::TimedOut);
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "bounded, not 30s"
    );
}

#[test]
fn output_bounded_reports_a_missing_program_as_not_found() {
    let error = output_bounded(
        &mut Command::new("flamewm-definitely-not-installed"),
        Duration::from_secs(1),
    )
    .expect_err("missing program");
    assert_eq!(error.kind(), ErrorKind::NotFound);
}
