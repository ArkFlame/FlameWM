//! Unit tests for the control module.

use super::media::*;
use super::publish::*;
use super::session::*;
use super::settings::*;
use super::*;

#[test]
fn removing_an_empty_workspace_invalidates_publication_after_reservation() {
    use flamewm_platform::workspace::WorkspacePlanner;

    let mut desktop = WaylandDesktop {
        mirror: Rc::new(RefCell::new(Mirror {
            workspace_count: 4,
            active_workspace: 0,
            workspace_revision: 7,
            ..Mirror::default()
        })),
        commands: Rc::new(RefCell::new(Vec::new())),
        staged_shortcuts: RefCell::new(None),
        pending_arrangement: RefCell::new(None),
        next_display_transaction: Cell::new(1),
    };
    let generation = Cell::new(12);
    let published_generation = Some(generation.get());
    let pending = Cell::new(false);
    let plan = WorkspacePlanner::remove(&desktop.workspace_snapshot().unwrap(), 3).unwrap();
    desktop.apply_workspace_plan(&plan).unwrap();
    let mut model = crate::model::WindowModel::new(4);
    // The active workspace does not move and there are no windows to
    // otherwise invalidate the mirror.
    assert!(!model.apply_workspace_plan(&plan));
    let mirror = desktop.mirror.borrow();
    assert_eq!(mirror.workspace_count, model.workspace_count());
    assert_eq!(mirror.active_workspace, model.current_workspace());
    assert_eq!(mirror.workspace_revision, plan.new_revision);
    invalidate_mirror_generation(&generation, &pending);
    assert_ne!(published_generation, Some(generation.get()));
    assert!(pending.get());
}

#[test]
fn queued_workspace_plans_reserve_topology_before_the_next_request() {
    use flamewm_platform::workspace::WorkspacePlanner;

    let mut desktop = WaylandDesktop {
        mirror: Rc::new(RefCell::new(Mirror {
            workspace_count: 4,
            active_workspace: 0,
            workspace_revision: 7,
            ..Mirror::default()
        })),
        commands: Rc::new(RefCell::new(Vec::new())),
        staged_shortcuts: RefCell::new(None),
        pending_arrangement: RefCell::new(None),
        next_display_transaction: Cell::new(1),
    };
    let before = desktop.workspace_snapshot().unwrap();
    let first = WorkspacePlanner::remove(&before, 1).unwrap();
    let stale = WorkspacePlanner::insert_after(&before, 1).unwrap();
    desktop.apply_workspace_plan(&first).unwrap();
    assert_eq!(
        desktop.apply_workspace_plan(&stale).unwrap_err().code,
        ErrorCode::StaleRevision
    );
    let reserved = desktop.workspace_snapshot().unwrap();
    assert_eq!((reserved.count, reserved.revision), (3, 8));
    assert_eq!(desktop.commands.borrow().len(), 1);
    let next = WorkspacePlanner::insert_after(&reserved, 1).unwrap();
    desktop.apply_workspace_plan(&next).unwrap();
    assert_eq!(desktop.commands.borrow().len(), 2);
    assert_eq!(desktop.workspace_snapshot().unwrap().revision, 9);
}
use flamewm_api::settings::{SettingValue, SettingsSnapshot};
use flamewm_api::shortcuts::KeyBinding;
use flamewm_api::system::{BrightnessSnapshot, ServiceAvailability, SystemAction, SystemSnapshot};
use flamewm_api::window::WindowSnapshot;
use flamewm_api::{DesktopAppId, ErrorCode, FlameError, OutputId, WindowRef};
use flamewm_integrations_linux::NetworkManagerSlot;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

/// Without `NetworkManager` on the system bus every network action fails `Unavailable`, and the
/// published snapshot stays unavailable: the shell never receives a fabricated network.
#[test]
fn network_actions_fail_unavailable_without_networkmanager() {
    let network = RefCell::new(
        NetworkManagerSlot::connect_with(|| Err(FlameError::unavailable("system bus absent")))
            .expect("an absent bus is an unavailable slot, not a constructor error"),
    );
    let snapshot = SystemSnapshot::default();
    for action in [
        SystemAction::Scan,
        SystemAction::Disconnect,
        SystemAction::SetWifiEnabled(true),
    ] {
        let error = network_action(&network, action, &snapshot).expect_err("no provider to act on");
        assert_eq!(error.code, ErrorCode::Unavailable);
    }
    assert_eq!(
        network.borrow().snapshot().availability,
        ServiceAvailability::Unavailable
    );
}

/// The shell's OSD treats its first observation as a baseline, so the media-key path must only
/// announce a system snapshot that actually differs from the one already published.
#[test]
fn brightness_updates_are_announced_only_when_the_level_moves() {
    let level = |percent: u8| SystemSnapshot {
        brightness: BrightnessSnapshot {
            availability: ServiceAvailability::Available,
            generation: 1,
            percent,
        },
        ..SystemSnapshot::default()
    };
    let mut published = None;
    let announced = |published: &mut Option<SystemSnapshot>, next: SystemSnapshot| {
        replace_if_changed(published, next).map(|(snapshot, _)| snapshot)
    };
    assert_eq!(
        announced(&mut published, level(40)),
        Some(level(40)),
        "the first observed level is announced once"
    );
    assert_eq!(
        announced(&mut published, level(40)),
        None,
        "an unchanged level is not announced again"
    );
    assert_eq!(
        announced(&mut published, level(45)),
        Some(level(45)),
        "a brightness key step is announced"
    );
}

/// The media-key volume cap follows the same `audioRaiseMaximum` key the mixer reads.
/// A Panels.SetEdge changes only the panels snapshot; it must be announced even when no window or
/// workspace moved, or the shell keeps the old edge until restart.
#[test]
fn panel_edge_change_is_announced_without_window_changes() {
    use flamewm_api::panels::PanelSnapshot;
    use flamewm_api::{PanelEdge, Rect};
    let panels = |edge| PanelsSnapshot {
        revision: 1,
        panels: vec![PanelSnapshot {
            output: OutputId::new("DP-1"),
            edge,
            logical_size: 44,
            visible: true,
            geometry: Rect::new(0, 0, 1350, 44),
            window: Rect::new(0, 0, 1350, 44),
        }],
        tasks: Vec::new(),
        pinned_apps: Vec::new(),
    };
    let mut published = None;
    assert!(
        replace_if_changed(&mut published, panels(PanelEdge::Bottom)).is_some(),
        "the first observed panels snapshot is announced once"
    );
    assert!(
        replace_if_changed(&mut published, panels(PanelEdge::Bottom)).is_none(),
        "an unchanged panels snapshot is not announced again"
    );
    let (moved, _) = replace_if_changed(&mut published, panels(PanelEdge::Left))
        .expect("an edge change is announced");
    assert_eq!(moved.panels[0].edge, PanelEdge::Left);
}

#[test]
fn raise_maximum_sets_the_media_volume_cap() {
    let mut snapshot = SettingsSnapshot::new(1);
    assert_eq!(volume_cap(&snapshot), 100, "missing key keeps the base cap");
    snapshot.values.insert(
        flamewm_platform::system::AUDIO_RAISE_MAXIMUM_KEY.to_owned(),
        SettingValue::Boolean(true),
    );
    assert_eq!(volume_cap(&snapshot), 150);
    snapshot.values.insert(
        flamewm_platform::system::AUDIO_RAISE_MAXIMUM_KEY.to_owned(),
        SettingValue::Boolean(false),
    );
    assert_eq!(volume_cap(&snapshot), 100);
}

/// A saved scale is reported for the output it names.
#[test]
fn saved_scales_are_reported_per_output() {
    let scales = shell_scales_from("scale.wayland-0=125\nscale.hdmi-a-1=150\n");
    assert_eq!(scales.get("wayland-0"), Some(&125));
    assert_eq!(scales.get("hdmi-a-1"), Some(&150));
}

/// An out-of-range scale invalidates the file, so the compositor falls back to the default
/// scale instead of reporting a value the rest of the product would reject.
#[test]
fn an_invalid_scale_is_not_reported() {
    assert_eq!(shell_scales_from("scale.wayland-0=111\n").len(), 0);
    assert_eq!(shell_scales_from("scale.wayland-0=50\n").len(), 0);
    assert_eq!(shell_scales_from("scale.wayland-0=500\n").len(), 0);
}

/// Unreadable settings must degrade to the default scale rather than failing the snapshot.
#[test]
fn unparsable_settings_yield_no_saved_scales() {
    assert_eq!(shell_scales_from("").len(), 0);
    assert_eq!(shell_scales_from("not = [valid").len(), 0);
}
/// Logout is offered only when the wrapper owns this process and is still its parent.
#[test]
fn logout_requires_the_wrapper_as_exact_parent() {
    use std::ffi::OsStr;
    let parent = rustix::process::Pid::from_raw(1234);
    assert!(managed_logout(
        Some(OsStr::new("1")),
        Some(OsStr::new("1234")),
        parent
    ));
    assert!(
        !managed_logout(Some(OsStr::new("1")), Some(OsStr::new("1235")), parent),
        "a different supervisor pid is not our parent"
    );
    assert!(
        !managed_logout(None, Some(OsStr::new("1234")), parent),
        "the wrapper must claim ownership"
    );
    assert!(
        !managed_logout(Some(OsStr::new("0")), Some(OsStr::new("1234")), parent),
        "any owner value other than 1 is not ownership"
    );
    assert!(
        !managed_logout(Some(OsStr::new("1")), Some(OsStr::new("bad")), parent),
        "an unparsable pid never matches"
    );
    assert!(
        !managed_logout(Some(OsStr::new("1")), Some(OsStr::new("1234")), None),
        "no parent means no owned session"
    );
}
/// The scale reader must reach a real file too, and a missing one must not fail the snapshot.
#[test]
fn saved_scales_come_from_the_settings_file_on_disk() {
    let dir = std::env::temp_dir().join(format!("flamewm-wayland-scale-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("settings.toml");
    std::fs::write(&path, "scale.wayland-0=150\n").unwrap();
    assert_eq!(shell_scales_at(&path).get("wayland-0"), Some(&150));
    assert!(shell_scales_at(&dir.join("absent.toml")).is_empty());
    let scales = super::settings::valid_shell_scales_at(&path).unwrap();
    assert_eq!(super::settings::scale_or_default(&scales, "wayland-0"), 150);
    assert_eq!(
        super::settings::scale_or_default(&scales, "wayland-DP-1"),
        100
    );
    std::fs::write(&path, "scale.wayland-0=137\n").unwrap();
    assert!(super::settings::valid_shell_scales_at(&path).is_none());
    assert!(super::settings::valid_shell_scales_at(&dir.join("absent.toml")).is_none());
    std::fs::write(&path, "").unwrap();
    let reset = super::settings::valid_shell_scales_at(&path).unwrap();
    assert_eq!(super::settings::scale_or_default(&reset, "wayland-0"), 100);
    std::fs::remove_dir_all(&dir).ok();
}
/// A shell geometry request must reject the same rects X11 rejects, before it reaches the
/// model, so a bad request cannot leave a window collapsed to zero size.
#[test]
fn geometry_requests_reject_invalid_rects() {
    for width in [0, -1] {
        let rect = flamewm_api::Rect::new(0, 0, width, 100);
        assert!(!rect.is_valid(), "width {width} must be invalid");
    }
    for height in [0, -5] {
        let rect = flamewm_api::Rect::new(0, 0, 100, height);
        assert!(!rect.is_valid(), "height {height} must be invalid");
    }
    // A negative origin is legal: windows may sit off the top-left corner, as in X11.
    assert!(flamewm_api::Rect::new(-4, 9, 640, 480).is_valid());
}
/// The staged/commit split must be safe on the real port: an uncommitted prepare changes
/// nothing, a rollback drops the staged set, and committing with nothing prepared is refused
/// instead of silently doing nothing.
#[test]
fn shortcut_staging_requires_a_commit() {
    use std::rc::Rc;

    use flamewm_api::ports::ShortcutPort;

    fn port() -> WaylandDesktop {
        WaylandDesktop {
            mirror: Rc::new(RefCell::new(Mirror::default())),
            commands: Rc::new(RefCell::new(Vec::new())),
            staged_shortcuts: RefCell::new(None),
            pending_arrangement: RefCell::new(None),
            next_display_transaction: Cell::new(1),
        }
    }

    let mut desktop = port();
    let mut desired = BTreeMap::new();
    desired.insert("window.close".to_owned(), KeyBinding::assigned("super+q"));

    assert!(
        desktop.commit_shortcuts().is_err(),
        "committing with nothing prepared must be refused"
    );

    desktop.prepare_shortcuts(&desired).unwrap();
    assert!(
        desktop.commands.borrow().is_empty(),
        "prepare alone must not touch the live table"
    );

    desktop.rollback_shortcuts();
    assert!(
        desktop.commit_shortcuts().is_err(),
        "a rolled-back set must not be committable"
    );

    desktop.prepare_shortcuts(&desired).unwrap();
    desktop.commit_shortcuts().unwrap();
    let commands = desktop.commands.borrow();
    assert_eq!(
        commands.as_slice(),
        [Command::SetShortcuts(desired)],
        "commit must queue exactly the prepared bindings"
    );
    assert!(
        desktop.staged_shortcuts.borrow().is_none(),
        "commit must drain the staged set"
    );
}
/// A hotkey saved in the settings file must reach the compositor at startup. This drives the
/// same `effective_registry` + `commit_startup` path the compositor runs, against a real file,
/// so a rebind survives a restart instead of falling back to compiled-in defaults.
#[test]
fn saved_hotkeys_reach_the_compositor_at_startup() {
    use flamewm_platform::services::shortcuts::{ShortcutService, effective_registry};
    use flamewm_platform::settings::ConfigStore;

    let dir = std::env::temp_dir().join(format!("flamewm-wayland-hotkeys-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("settings.toml");
    std::fs::write(&path, "hotkey.WorkspaceLeft=Ctrl+Super+h\n").unwrap();

    let settings = ConfigStore::default()
        .parse_snapshot(&std::fs::read_to_string(&path).unwrap())
        .unwrap();
    let registry = effective_registry(&settings.hotkeys, settings.assistant_enabled).unwrap();
    assert_eq!(
        registry.bindings().get("WorkspaceLeft").cloned(),
        Some(KeyBinding::assigned("Ctrl+Super+h")),
        "the saved rebound chord must win over the default"
    );

    let mut desktop = WaylandDesktop {
        mirror: Rc::new(RefCell::new(Mirror::default())),
        commands: Rc::new(RefCell::new(Vec::new())),
        staged_shortcuts: RefCell::new(None),
        pending_arrangement: RefCell::new(None),
        next_display_transaction: Cell::new(1),
    };
    ShortcutService::default()
        .commit_startup(&mut desktop, registry.clone())
        .unwrap();

    let commands = desktop.commands.borrow();
    match commands.as_slice() {
        [Command::SetShortcuts(bindings)] => {
            assert_eq!(
                bindings.get("WorkspaceLeft"),
                Some(&KeyBinding::assigned("Ctrl+Super+h")),
                "the compositor must receive the rebind, not the default"
            );
            assert_eq!(
                bindings.len(),
                registry.bindings().len(),
                "the whole effective set is delivered, not just the rebound action"
            );
        }
        other => panic!("expected one SetShortcuts command, got {other:?}"),
    }
    drop(commands);
    std::fs::remove_dir_all(&dir).ok();
}
/// `titlebars` and `windowMargin` are read out of the committed snapshot the way X11 reads its
/// live copies: a missing value keeps the product default, and an out-of-range margin falls back
/// instead of being applied.
#[test]
fn edge_snap_settings_default_and_clamp_like_x11() {
    use flamewm_api::settings::{SettingValue, SettingsSnapshot};

    let mut snapshot = SettingsSnapshot {
        revision: 1,
        values: BTreeMap::new(),
    };
    assert_eq!(edge_snap_settings(&snapshot), (true, 16));
    snapshot
        .values
        .insert("edgeSnap.enabled".into(), SettingValue::Boolean(false));
    snapshot
        .values
        .insert("edgeSnap.thresholdPx".into(), SettingValue::Integer(40));
    assert_eq!(edge_snap_settings(&snapshot), (false, 40));
    snapshot
        .values
        .insert("edgeSnap.thresholdPx".into(), SettingValue::Integer(500));
    assert_eq!(
        edge_snap_settings(&snapshot),
        (false, 16),
        "out of range keeps the default"
    );
    snapshot.values.insert(
        "edgeSnap.thresholdPx".into(),
        SettingValue::Text("wide".into()),
    );
    assert_eq!(edge_snap_settings(&snapshot), (false, 16));
}

#[test]
fn chrome_settings_follow_the_committed_snapshot() {
    use flamewm_api::settings::{SettingValue, SettingsSnapshot};
    use flamewm_platform::settings::ProductSettings;

    let defaults = ProductSettings::default();
    let mut snapshot = SettingsSnapshot {
        revision: 1,
        values: BTreeMap::new(),
    };
    assert_eq!(
        chrome_settings(&snapshot),
        (defaults.titlebars, i32::from(defaults.window_margin)),
        "an empty snapshot yields the product defaults"
    );

    snapshot
        .values
        .insert("titlebars".to_owned(), SettingValue::Boolean(false));
    snapshot
        .values
        .insert("windowMargin".to_owned(), SettingValue::Integer(8));
    assert_eq!(chrome_settings(&snapshot), (false, 8));

    // `validate` rejects a margin above 32, so a value that slipped through falls back.
    snapshot
        .values
        .insert("windowMargin".to_owned(), SettingValue::Integer(33));
    assert_eq!(
        chrome_settings(&snapshot).1,
        i32::from(defaults.window_margin),
        "an out-of-range margin falls back to the default"
    );
    snapshot
        .values
        .insert("windowMargin".to_owned(), SettingValue::Integer(-1));
    assert_eq!(
        chrome_settings(&snapshot).1,
        i32::from(defaults.window_margin)
    );
    // 0 is a real value (no margin), not a fallback to the default.
    snapshot
        .values
        .insert("windowMargin".to_owned(), SettingValue::Integer(0));
    assert_eq!(chrome_settings(&snapshot).1, 0);

    // An ill-typed value must not be trusted either.
    snapshot
        .values
        .insert("titlebars".to_owned(), SettingValue::Text("yes".to_owned()));
    assert_eq!(chrome_settings(&snapshot).0, defaults.titlebars);
}
/// Carrying a window to another workspace must move it *and* reveal that workspace, with no
/// intermediate state: the point of the combined call is that the two halves cannot disagree.
#[test]
fn carrying_a_window_switches_to_the_target_workspace() {
    fn port() -> WaylandDesktop {
        WaylandDesktop {
            mirror: Rc::new(RefCell::new(Mirror::default())),
            commands: Rc::new(RefCell::new(Vec::new())),
            staged_shortcuts: RefCell::new(None),
            pending_arrangement: RefCell::new(None),
            next_display_transaction: Cell::new(1),
        }
    }

    use flamewm_api::ports::WorkspacePort;

    let mut desktop = port();
    // The window must be managed, so put a snapshot in the mirror the port reads.
    desktop.mirror.borrow_mut().windows.push(WindowSnapshot {
        reference: WindowRef {
            id: 1,
            generation: 1,
        },
        title: String::new(),
        app_id: DesktopAppId::new("test"),
        outer_geometry: flamewm_api::Rect::default(),
        restore_geometry: flamewm_api::Rect::default(),
        state: flamewm_api::window::WindowState::Normal,
        sticky: false,
        focused: false,
        workspace: flamewm_api::WorkspaceRef::default(),
        output: OutputId::new("wayland-0"),
        state_generation: 1,
        unresponsive: false,
        skip_taskbar: false,
        attention: false,
    });
    desktop
        .switch_workspace_with_window(
            WindowRef {
                id: 1,
                generation: 1,
            },
            2,
            0,
        )
        .unwrap();
    assert_eq!(
        desktop.commands.borrow().as_slice(),
        [Command::SwitchWithWindow { id: 1, target: 2 }],
        "one command carries both halves"
    );
}

// REGRESSION: Wayland occupancy counts the mirror's windows per workspace, excluding sticky windows,
// so the pager and GetWorkspaces agree with the compositor window model.
#[test]
fn mirror_occupancy_counts_windows_per_workspace() {
    use flamewm_api::WorkspaceRef;
    use flamewm_api::window::WindowState;

    fn window_on(index: i32, id: u64) -> WindowSnapshot {
        WindowSnapshot {
            reference: WindowRef::new(id, 1),
            title: String::new(),
            app_id: DesktopAppId::default(),
            outer_geometry: flamewm_api::Rect::new(0, 0, 10, 10),
            restore_geometry: flamewm_api::Rect::new(0, 0, 10, 10),
            state: WindowState::Normal,
            sticky: index < 0,
            focused: false,
            workspace: WorkspaceRef::new(index, 1),
            output: OutputId::new("wayland-0"),
            state_generation: 1,
            unresponsive: false,
            skip_taskbar: false,
            attention: false,
        }
    }

    let mirror = Mirror {
        panel_coordinate_scale_percent: 100,
        windows: vec![window_on(1, 1), window_on(1, 2), window_on(-1, 3)],
        workspace_count: 3,
        ..Mirror::default()
    };
    assert_eq!(mirror.workspace_occupancy(), vec![0, 2, 0]);
}

/// Test fixture: a live output with the fields the display snapshot reads.
fn output_snapshot(
    id: &OutputId,
    connector: &str,
    primary: bool,
    geometry: Rect,
) -> OutputSnapshot {
    OutputSnapshot {
        id: id.clone(),
        connector: connector.to_owned(),
        edid_identity: String::new(),
        connected: true,
        primary,
        geometry,
        current_mode: ModeId(1),
        modes: Vec::new(),
        shell_scale_percent: 100,
        rotation: flamewm_api::display::Rotation::Normal,
    }
}

/// A second monitor is listed beside the primary, and a window on it gets that monitor's work area
/// rather than the primary's.
#[test]
fn every_mirror_output_is_reported_with_its_own_work_area() {
    use flamewm_api::Rect;
    use flamewm_api::WorkspaceRef;
    use flamewm_api::ports::{DisplayPort, WindowPort, WorkAreaPort};
    use flamewm_api::window::WindowState;

    let primary = OutputId::new("wayland-0");
    let side = OutputId::new("wayland-2");
    let window = WindowSnapshot {
        reference: WindowRef::new(7, 1),
        title: String::new(),
        app_id: DesktopAppId::default(),
        outer_geometry: Rect::new(1700, 100, 400, 300),
        restore_geometry: Rect::new(1700, 100, 400, 300),
        state: WindowState::Normal,
        sticky: false,
        focused: false,
        workspace: WorkspaceRef::new(1, 1),
        output: side.clone(),
        state_generation: 1,
        unresponsive: false,
        skip_taskbar: false,
        attention: false,
    };
    let desktop = WaylandDesktop {
        mirror: Rc::new(RefCell::new(Mirror {
            panel_coordinate_scale_percent: 100,
            windows: vec![window],
            outputs: vec![
                output_snapshot(&primary, "eDP-1", true, Rect::new(0, 0, 1600, 900)),
                output_snapshot(&side, "VGA-1", false, Rect::new(1600, 0, 1360, 768)),
            ],
            work_areas: vec![
                (primary.clone(), Rect::new(0, 0, 1600, 870)),
                (side.clone(), Rect::new(1600, 0, 1360, 740)),
            ],
            ..Mirror::default()
        })),
        commands: Rc::new(RefCell::new(Vec::new())),
        staged_shortcuts: RefCell::new(None),
        pending_arrangement: RefCell::new(None),
        next_display_transaction: Cell::new(1),
    };

    let display = desktop.display_snapshot().expect("display snapshot");
    assert_eq!(display.outputs.len(), 2, "both live outputs are reported");
    assert!(display.outputs[0].primary && !display.outputs[1].primary);
    assert_eq!(display.outputs[1].connector, "VGA-1");
    assert_eq!(display.outputs[1].id, side);
    assert_eq!(display.outputs[1].geometry, Rect::new(1600, 0, 1360, 768));
    assert_eq!(
        desktop
            .work_area(WindowRef::new(7, 1))
            .expect("managed window"),
        Rect::new(1600, 0, 1360, 740),
        "a window on the side output reserves against that output's work area"
    );
    assert_eq!(desktop.base_work_areas().expect("work areas").len(), 2);
}

#[test]
fn native_arrangement_keeps_or_restores_all_output_origins() {
    use flamewm_api::Rect;
    use flamewm_api::display::{OutputPlacement, TopologyChange};

    let left = OutputId::new("wayland-eDP-1");
    let right = OutputId::new("wayland-DP-1");
    let mut desktop = WaylandDesktop {
        mirror: Rc::new(RefCell::new(Mirror {
            connector_output_ids: true,
            outputs: vec![
                output_snapshot(&left, "eDP-1", true, Rect::new(0, 0, 1600, 900)),
                output_snapshot(&right, "DP-1", false, Rect::new(1600, 0, 1360, 768)),
            ],
            work_areas: vec![
                (left.clone(), Rect::new(0, 0, 1600, 870)),
                (right.clone(), Rect::new(1600, 0, 1360, 740)),
            ],
            ..Mirror::default()
        })),
        commands: Rc::new(RefCell::new(Vec::new())),
        staged_shortcuts: RefCell::new(None),
        pending_arrangement: RefCell::new(None),
        next_display_transaction: Cell::new(1),
    };
    let swapped = vec![
        OutputPlacement {
            output: left.clone(),
            x: 1360,
            y: 0,
        },
        OutputPlacement {
            output: right.clone(),
            x: 0,
            y: 0,
        },
    ];
    let invalid = vec![swapped[0].clone(), swapped[0].clone()];
    assert!(
        desktop
            .apply_topology(&TopologyChange::SetArrangement(invalid))
            .is_err()
    );
    assert_eq!(desktop.display_snapshot().unwrap().outputs[0].geometry.x, 0);
    assert!(desktop.commands.borrow().is_empty());
    let transaction = desktop
        .apply_topology(&TopologyChange::SetArrangement(swapped.clone()))
        .expect("native arrangement");
    assert_eq!(
        desktop.display_snapshot().unwrap().outputs[0].geometry.x,
        1360
    );
    assert_eq!(desktop.mirror.borrow().work_areas[0].1.x, 1360);
    assert!(desktop.keep_mode(TransactionId(transaction.0 + 1)).is_err());
    desktop
        .revert_mode(transaction)
        .expect("restore previous layout");
    assert_eq!(desktop.display_snapshot().unwrap().outputs[0].geometry.x, 0);
    assert_eq!(
        desktop.display_snapshot().unwrap().outputs[1].geometry.x,
        1600
    );
    assert_eq!(desktop.commands.borrow().len(), 2);
    let transaction = desktop
        .apply_topology(&TopologyChange::SetArrangement(swapped))
        .expect("second arrangement");
    assert!(
        desktop.keep_mode(transaction).is_err(),
        "cannot keep before compositor applies"
    );
    if let Some(Command::SetOutputArrangement(_, status)) = desktop.commands.borrow().last() {
        status.set(ArrangementStatus::Applied);
    }
    desktop.keep_mode(transaction).expect("keep new layout");
    assert_eq!(
        desktop.display_snapshot().unwrap().outputs[0].geometry.x,
        1360
    );
    assert_eq!(desktop.commands.borrow().len(), 3);
}

#[test]
fn rejected_arrangement_cannot_be_kept_and_can_be_retired() {
    let output = OutputId::new("wayland-eDP-1");
    let mut desktop = WaylandDesktop {
        mirror: Rc::new(RefCell::new(Mirror {
            connector_output_ids: true,
            outputs: vec![output_snapshot(
                &output,
                "eDP-1",
                true,
                Rect::new(0, 0, 1000, 800),
            )],
            ..Mirror::default()
        })),
        commands: Rc::new(RefCell::new(Vec::new())),
        staged_shortcuts: RefCell::new(None),
        pending_arrangement: RefCell::new(None),
        next_display_transaction: Cell::new(1),
    };
    let transaction = desktop
        .apply_topology(&TopologyChange::SetArrangement(vec![OutputPlacement {
            output,
            x: 0,
            y: 0,
        }]))
        .expect("begin arrangement");
    if let Some(Command::SetOutputArrangement(_, status)) = desktop.commands.borrow().last() {
        status.set(ArrangementStatus::Rejected("test refusal"));
    }
    assert!(desktop.keep_mode(transaction).is_err());
    desktop
        .revert_mode(transaction)
        .expect("retire rejected transaction");
    assert_eq!(
        desktop.commands.borrow().len(),
        1,
        "rejected apply needs no rollback command"
    );
}

/// The layout the user runs: a 1920x1080 panel at 125% (1536x864 logical) is the primary at the
/// origin, and a 1360x768 HDMI monitor at 100% sits to its right.
fn user_layout_desktop() -> (WaylandDesktop, OutputId, OutputId) {
    use flamewm_api::Rect;

    let panel = OutputId::new("wayland-eDP-1");
    let hdmi = OutputId::new("wayland-HDMI-A-1");
    let desktop = WaylandDesktop {
        mirror: Rc::new(RefCell::new(Mirror {
            connector_output_ids: true,
            outputs: vec![
                output_snapshot(&panel, "eDP-1", true, Rect::new(0, 0, 1536, 864)),
                output_snapshot(&hdmi, "HDMI-A-1", false, Rect::new(1536, 0, 1360, 768)),
            ],
            work_areas: vec![
                (panel.clone(), Rect::new(0, 0, 1536, 824)),
                (hdmi.clone(), Rect::new(1536, 0, 1360, 738)),
            ],
            ..Mirror::default()
        })),
        commands: Rc::new(RefCell::new(Vec::new())),
        staged_shortcuts: RefCell::new(None),
        pending_arrangement: RefCell::new(None),
        next_display_transaction: Cell::new(1),
    };
    (desktop, panel, hdmi)
}

/// Marks the newest queued native command as applied, as the compositor does on its next turn.
fn apply_queued_native_command(desktop: &WaylandDesktop) {
    match desktop.commands.borrow().last() {
        Some(
            Command::SetOutputArrangement(_, status) | Command::SetPreferredPrimary(_, status),
        ) => {
            status.set(ArrangementStatus::Applied);
        }
        other => panic!("expected a native display command, got {other:?}"),
    }
}

#[test]
fn discarded_queued_arrangement_cannot_be_applied_later() {
    let (mut desktop, _, hdmi) = user_layout_desktop();
    let transaction = desktop
        .apply_topology(&TopologyChange::SetPrimary(hdmi))
        .expect("queue primary");
    desktop
        .discard_mode(transaction)
        .expect("discard transaction");
    assert!(desktop.pending_arrangement.borrow().is_none());
    assert!(matches!(
        desktop.commands.borrow().last(),
        Some(Command::SetPreferredPrimary(_, status))
            if matches!(status.get(), ArrangementStatus::Rejected(_))
    ));
}

fn primary_connector(desktop: &WaylandDesktop) -> String {
    let snapshot = desktop.display_snapshot().expect("display snapshot");
    let primaries: Vec<_> = snapshot.outputs.iter().filter(|o| o.primary).collect();
    assert_eq!(primaries.len(), 1, "exactly one primary is reported");
    primaries[0].connector.clone()
}

#[test]
fn primary_switch_on_the_user_layout_is_applied_kept_and_reverted() {
    use flamewm_api::display::TopologyChange;

    let (mut desktop, panel, hdmi) = user_layout_desktop();
    assert_eq!(primary_connector(&desktop), "eDP-1");

    let transaction = desktop
        .apply_topology(&TopologyChange::SetPrimary(hdmi.clone()))
        .expect("switching primary to the HDMI monitor is supported");
    assert_eq!(primary_connector(&desktop), "HDMI-A-1");
    assert!(
        desktop.keep_mode(transaction).is_err(),
        "cannot keep before the compositor applies the primary"
    );
    apply_queued_native_command(&desktop);
    desktop.keep_mode(transaction).expect("keep the primary");
    assert_eq!(primary_connector(&desktop), "HDMI-A-1");

    let second = desktop
        .apply_topology(&TopologyChange::SetPrimary(panel.clone()))
        .expect("switch back");
    apply_queued_native_command(&desktop);
    desktop.revert_mode(second).expect("revert the primary");
    assert_eq!(
        primary_connector(&desktop),
        "HDMI-A-1",
        "revert restores HDMI"
    );
    assert!(
        matches!(
            desktop.commands.borrow().last(),
            Some(Command::SetPreferredPrimary(connector, _)) if connector == "HDMI-A-1"
        ),
        "revert queues the compositor restore of the previous primary"
    );
}

#[test]
fn refused_primary_switch_says_why_and_leaves_the_layout_alone() {
    use flamewm_api::display::TopologyChange;

    let (mut desktop, _panel, hdmi) = user_layout_desktop();
    let transaction = desktop
        .apply_topology(&TopologyChange::SetPrimary(hdmi))
        .expect("begin primary switch");
    if let Some(Command::SetPreferredPrimary(_, status)) = desktop.commands.borrow().last() {
        status.set(ArrangementStatus::Rejected(
            "the chosen monitor is no longer connected",
        ));
    }
    let error = desktop
        .keep_mode(transaction)
        .expect_err("a refused primary cannot be kept");
    assert_eq!(error.code, ErrorCode::Conflict);
    assert!(
        error.to_string().contains("no longer connected"),
        "the keep error names the refusal: {error}"
    );
    desktop
        .revert_mode(transaction)
        .expect("retire the refused primary");
    assert_eq!(primary_connector(&desktop), "eDP-1");
}

#[test]
fn user_layout_swap_puts_the_hdmi_monitor_at_the_origin() {
    use flamewm_api::Rect;
    use flamewm_api::display::{OutputPlacement, TopologyChange};

    let (mut desktop, panel, hdmi) = user_layout_desktop();
    // HDMI moves to the origin and the panel goes to its right, edge to edge at x = 1360.
    let swapped = vec![
        OutputPlacement {
            output: hdmi.clone(),
            x: 0,
            y: 0,
        },
        OutputPlacement {
            output: panel.clone(),
            x: 1360,
            y: 0,
        },
    ];
    let transaction = desktop
        .apply_topology(&TopologyChange::SetArrangement(swapped))
        .expect("the swapped layout is accepted");
    apply_queued_native_command(&desktop);
    desktop.keep_mode(transaction).expect("keep the swap");
    let snapshot = desktop.display_snapshot().expect("display snapshot");
    let geometry = |id: &OutputId| {
        snapshot
            .outputs
            .iter()
            .find(|o| o.id == *id)
            .expect("output present")
            .geometry
    };
    assert_eq!(geometry(&hdmi), Rect::new(0, 0, 1360, 768));
    assert_eq!(geometry(&panel), Rect::new(1360, 0, 1536, 864));
}

#[test]
fn revert_reconnects_baseline_after_a_scale_change() {
    let a = OutputId::new("wayland-A");
    let b = OutputId::new("wayland-B");
    let mut desktop = WaylandDesktop {
        mirror: Rc::new(RefCell::new(Mirror {
            connector_output_ids: true,
            outputs: vec![
                output_snapshot(&a, "A", true, Rect::new(0, 0, 1000, 800)),
                output_snapshot(&b, "B", false, Rect::new(1000, 0, 800, 600)),
            ],
            ..Mirror::default()
        })),
        commands: Rc::new(RefCell::new(Vec::new())),
        staged_shortcuts: RefCell::new(None),
        pending_arrangement: RefCell::new(None),
        next_display_transaction: Cell::new(1),
    };
    let transaction = desktop
        .apply_topology(&TopologyChange::SetArrangement(vec![
            OutputPlacement {
                output: a.clone(),
                x: 800,
                y: 0,
            },
            OutputPlacement {
                output: b.clone(),
                x: 0,
                y: 0,
            },
        ]))
        .expect("preview swapped outputs");
    if let Some(Command::SetOutputArrangement(_, status)) = desktop.commands.borrow().last() {
        status.set(ArrangementStatus::Applied);
    }
    // The original A now occupies 800 logical pixels, so B's old x=1000 leaves a gap.
    desktop.mirror.borrow_mut().outputs[0].geometry.width = 800;
    desktop
        .revert_mode(transaction)
        .expect("restore resized baseline");
    let mirror = desktop.mirror.borrow();
    assert_eq!(mirror.outputs[0].geometry.x, 0);
    assert_eq!(mirror.outputs[1].geometry.x, 800);
    let commands = desktop.commands.borrow();
    assert!(
        matches!(commands.last(), Some(Command::SetOutputArrangement(placements, _))
        if placements[0].output == a && placements[0].x == 0
            && placements[1].output == b && placements[1].x == 800)
    );
}
