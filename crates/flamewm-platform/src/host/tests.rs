use std::collections::BTreeMap;

use flamewm_api::display::{DisplayMode, DisplaySnapshot, OutputSnapshot};
use flamewm_api::geometry::{Rect, Size};
use flamewm_api::input::PointerPosition;
use flamewm_api::ports::{
    ApplicationPort, DisplayPort, InputPort, SessionPort, ShortcutPort, WindowPort, WorkspacePort,
};
use flamewm_api::settings::{SettingValue, SettingsChange, SettingsTransaction};
use flamewm_api::shortcuts::{ACTION_TOGGLE_START_MENU, ACTION_WINDOW_CLOSE, KeyBinding};
use flamewm_api::window::WindowSnapshot;
use flamewm_api::workspace::{WorkspacePlan, WorkspaceSnapshot};

use super::*;

struct FakeEngine {
    display: DisplaySnapshot,
    reverted: Vec<TransactionId>,
    windows: Vec<WindowSnapshot>,
    workspace_count: Option<usize>,
    /// Scale slot per output when the fake acts as the Wayland backend; `None` keys by output name.
    wayland_slots: Option<BTreeMap<String, usize>>,
}

impl WindowPort for FakeEngine {
    fn get(&self, _window: WindowRef) -> FlameResult<WindowSnapshot> {
        Err(FlameError::new(ErrorCode::NotFound, "no windows"))
    }
    fn snapshot(&self) -> FlameResult<Vec<WindowSnapshot>> {
        Ok(self.windows.clone())
    }
    fn activate(&mut self, _window: WindowRef) -> FlameResult<()> {
        Ok(())
    }
    fn minimize(&mut self, _window: WindowRef) -> FlameResult<()> {
        Ok(())
    }
    fn maximize(&mut self, _window: WindowRef) -> FlameResult<()> {
        Ok(())
    }
    fn restore(&mut self, _window: WindowRef) -> FlameResult<()> {
        Ok(())
    }
    fn close(&mut self, _window: WindowRef) -> FlameResult<()> {
        Ok(())
    }
    fn set_outer_geometry(&mut self, _window: WindowRef, _geometry: Rect) -> FlameResult<()> {
        Ok(())
    }
    fn work_area(&self, _window: WindowRef) -> FlameResult<Rect> {
        Err(FlameError::new(ErrorCode::NotFound, "no windows"))
    }
    fn output(&self, _window: WindowRef) -> FlameResult<OutputId> {
        Err(FlameError::new(ErrorCode::NotFound, "no windows"))
    }
}

impl WorkspacePort for FakeEngine {
    fn workspace_snapshot(&self) -> FlameResult<WorkspaceSnapshot> {
        let Some(count) = self.workspace_count else {
            return Err(FlameError::new(ErrorCode::Unsupported, "fake workspace"));
        };
        Ok(WorkspaceSnapshot {
            revision: 1,
            count,
            active_index: 0,
            last_index: None,
            names: Vec::new(),
            occupancy: Vec::new(),
        })
    }
    fn activate_workspace(&mut self, _index: usize, _expected_revision: u64) -> FlameResult<()> {
        Err(FlameError::new(ErrorCode::Unsupported, "fake workspace"))
    }
    fn move_window_to_workspace(&mut self, _window: WindowRef, _target: usize) -> FlameResult<()> {
        Err(FlameError::new(ErrorCode::Unsupported, "fake workspace"))
    }
    fn switch_workspace_with_window(
        &mut self,
        _window: WindowRef,
        _target: usize,
        _expected_revision: u64,
    ) -> FlameResult<()> {
        Err(FlameError::new(ErrorCode::Unsupported, "fake workspace"))
    }
    fn apply_workspace_plan(&mut self, _plan: &WorkspacePlan) -> FlameResult<()> {
        Err(FlameError::new(ErrorCode::Unsupported, "fake workspace"))
    }
}

impl DisplayPort for FakeEngine {
    fn scale_keys(&self, output: &OutputId) -> Vec<String> {
        match &self.wayland_slots {
            // Like the Wayland port: an output with no slot gets no key.
            Some(slots) => match slots.get(output.as_str()) {
                Some(slot) => flamewm_api::ports::wayland_scale_keys(*slot),
                None => Vec::new(),
            },
            None => vec![output.as_str().to_owned()],
        }
    }
    fn display_snapshot(&self) -> FlameResult<DisplaySnapshot> {
        Ok(self.display.clone())
    }
    fn apply_mode(&mut self, _output: &OutputId, _mode: ModeId) -> FlameResult<TransactionId> {
        Ok(TransactionId(7))
    }
    fn keep_mode(&mut self, _transaction: TransactionId) -> FlameResult<()> {
        Ok(())
    }
    fn revert_mode(&mut self, transaction: TransactionId) -> FlameResult<()> {
        self.reverted.push(transaction);
        Ok(())
    }
}

impl ShortcutPort for FakeEngine {
    fn prepare_shortcuts(&mut self, _desired: &BTreeMap<String, KeyBinding>) -> FlameResult<()> {
        Ok(())
    }
    fn commit_shortcuts(&mut self) -> FlameResult<()> {
        Ok(())
    }
    fn rollback_shortcuts(&mut self) {}
}

impl InputPort for FakeEngine {
    fn root_pointer(&self) -> FlameResult<PointerPosition> {
        Err(FlameError::new(ErrorCode::Unsupported, "fake input"))
    }
}

impl ApplicationPort for FakeEngine {
    fn launch(
        &mut self,
        _app: &DesktopAppId,
        _options: &ApplicationLaunchOptions,
    ) -> FlameResult<()> {
        Ok(())
    }
    fn launch_uri(&mut self, _uri: &str) -> FlameResult<()> {
        Ok(())
    }
}

impl SessionPort for FakeEngine {
    fn session_capabilities(&self) -> SessionCapabilities {
        SessionCapabilities::default()
    }
    fn perform_session_action(&mut self, _action: SessionAction) -> FlameResult<()> {
        Ok(())
    }
}

fn fake_display(shell_scale_percent: u16) -> DisplaySnapshot {
    DisplaySnapshot {
        generation: 1,
        outputs: vec![OutputSnapshot {
            id: OutputId::new("default"),
            connector: "default".to_owned(),
            edid_identity: String::new(),
            connected: true,
            primary: true,
            geometry: Rect {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
            },
            current_mode: ModeId(1),
            modes: Vec::new(),
            shell_scale_percent,

            rotation: flamewm_api::display::Rotation::Normal,
        }],
        pending: None,
    }
}

#[test]
fn unconfirmed_display_mode_reverts_only_after_deadline_tick() {
    let path = fixture_path("display-tick");
    std::fs::write(&path, "").expect("write settings fixture");
    let mut display = fake_display(100);
    display.outputs[0].modes = vec![
        DisplayMode {
            id: ModeId(1),
            resolution: Size {
                width: 1920,
                height: 1080,
            },
            refresh_millihz: 60_000,
            preferred: true,
        },
        DisplayMode {
            id: ModeId(5),
            resolution: Size {
                width: 1280,
                height: 720,
            },
            refresh_millihz: 60_000,
            preferred: false,
        },
    ];
    let mut host = host_with_display(&path, display);
    host.start().expect("host starts");
    let generation = display_generation(&mut host);
    let begun = host.begin_display_mode(&OutputId::new("default"), ModeId(5), generation, 0);
    let _ = std::fs::remove_file(&path);
    assert_eq!(begun.expect("mode change begins"), TransactionId(7));

    // Before the 15s confirmation deadline the tick must not revert.
    assert!(!host.tick_display_transactions(14_999).expect("tick"));
    assert_eq!(host.engine().reverted, []);

    // At the deadline the pending transaction is reverted and cleared.
    assert!(host.tick_display_transactions(15_000).expect("tick"));
    assert_eq!(host.engine().reverted, vec![TransactionId(7)]);
    let snapshot = host.display_snapshot().expect("display snapshot");
    assert!(snapshot.pending.is_none());
}

#[test]
fn start_applies_persisted_per_output_scale_to_display_snapshot() {
    let path = fixture_path("scale");
    std::fs::write(&path, "scale.default=125\n").expect("write settings fixture");
    let mut host = host_at(&path, 100);
    let started = host.start();
    let _ = std::fs::remove_file(&path);
    started.expect("host starts");
    assert_eq!(cached_scale(&host), Some(125));
}

#[test]
fn persisted_scale_applies_to_output_that_appears_after_startup() {
    let path = fixture_path("late-output-scale");
    std::fs::write(&path, "scale.wayland-Virtual-2=125\n").expect("write settings fixture");
    // Startup sees only the placeholder output, so the DRM connector's saved scale cannot apply yet.
    let mut host = host_at(&path, 100);
    let started = host.start();
    started.expect("host starts");
    // The Wayland backend announces the connector later, through a new engine snapshot.
    let mut late = fake_display(100);
    late.outputs[0].id = OutputId::new("wayland-Virtual-2");
    late.outputs[0].connector = "Virtual-2".to_owned();
    host.engine_mut().display = late;
    let snapshot = host.display_snapshot();
    let _ = std::fs::remove_file(&path);
    let snapshot = snapshot.expect("display snapshot");
    assert_eq!(snapshot.outputs[0].shell_scale_percent, 125);
}

#[test]
fn connected_output_ids_skip_disconnected_outputs() {
    let mut display = fake_display(100);
    let mut gone = display.outputs[0].clone();
    gone.id = OutputId::new("wayland-Virtual-1");
    gone.connected = false;
    display.outputs.push(gone);
    assert_eq!(
        super::displays::connected_output_ids(Some(&display)),
        std::collections::BTreeSet::from([OutputId::new("default")])
    );
    assert!(super::displays::connected_output_ids(None).is_empty());
}

#[test]
fn startup_seeded_scale_sizes_panel_like_live_scale_change() {
    use crate::panel::logical_to_physical;

    let path = fixture_path("startup-panel-scale");
    std::fs::write(
        &path,
        "scale.default=125\ntaskbarHeight=72\ntaskbarStyle=classic\n",
    )
    .expect("write settings fixture");
    let mut display = fake_display(100);
    display.outputs[0].geometry = Rect {
        x: 0,
        y: 0,
        width: 1350,
        height: 641,
    };
    let mut host = host_with_display(&path, display);
    let started = host.start();
    let _ = std::fs::remove_file(&path);
    started.expect("host starts");

    let panel = host.panels.snapshot().panels[0].clone();
    assert_eq!(panel.logical_size, 72);
    assert_eq!(logical_to_physical(72, 125), 90);
    assert_eq!(panel.geometry.height, 90);
    // The default test backend uses native layout coordinates at 100%.
    // UI scale changes the bar thickness without scaling the output width.
    assert_eq!(panel.geometry.width, 1350);
}

#[test]
fn runtime_scale_setting_resyncs_panel_thickness() {
    let path = fixture_path("runtime-panel-scale");
    std::fs::write(&path, "").expect("write settings fixture");
    let mut host = host_at(&path, 100);
    host.start().expect("host starts");
    assert_eq!(host.panels.snapshot().panels[0].geometry.height, 44);

    let revision = host.settings_snapshot().revision;
    let applied = host.apply_settings(&SettingsTransaction {
        expected_revision: revision,
        changes: vec![SettingsChange {
            key: "scale.default".to_owned(),
            value: Some(SettingValue::Integer(125)),
        }],
        reset_section: None,
    });
    let _ = std::fs::remove_file(&path);
    applied.expect("valid runtime scale applies");

    let panels = host.panels.snapshot();
    assert_eq!(panels.panels[0].logical_size, 44);
    assert_eq!(panels.panels[0].geometry.height, 55);
}

#[test]
fn runtime_scale_setting_updates_display_snapshot_and_rejects_invalid_values() {
    let path = fixture_path("runtime-scale");
    std::fs::write(&path, "").expect("write settings fixture");
    let mut host = host_at(&path, 100);
    host.start().expect("host starts");
    let transaction = |revision: u64, scale: i64| SettingsTransaction {
        expected_revision: revision,
        changes: vec![SettingsChange {
            key: "scale.default".to_owned(),
            value: Some(SettingValue::Integer(scale)),
        }],
        reset_section: None,
    };

    let revision = host.settings_snapshot().revision;
    let applied = host.apply_settings(&transaction(revision, 125));
    assert!(applied.is_ok(), "valid scale applies: {applied:?}");
    assert_eq!(cached_scale(&host), Some(125));

    let revision = host.settings_snapshot().revision;
    let rejected = host.apply_settings(&transaction(revision, 133));
    let _ = std::fs::remove_file(&path);
    assert_eq!(
        rejected.expect_err("invalid scale is rejected").code,
        ErrorCode::InvalidArgument
    );
    assert_eq!(cached_scale(&host), Some(125));
}

#[test]
fn set_shell_scale_resyncs_panel_thickness() {
    let path = fixture_path("set-shell-scale-panel");
    std::fs::write(&path, "").expect("write settings fixture");
    let mut host = host_at(&path, 100);
    host.start().expect("host starts");
    assert_eq!(host.panels.snapshot().panels[0].geometry.height, 44);

    let generation = display_generation(&mut host);
    let changed = host
        .set_shell_scale(&OutputId::new("default"), 125, generation)
        .expect("shell scale applies");
    let _ = std::fs::remove_file(&path);
    assert!(changed);

    // 44 logical px at 125% rounds to 55 physical px via logical_to_physical.
    let panels = host.panels.snapshot();
    assert_eq!(panels.panels[0].logical_size, 44);
    assert_eq!(panels.panels[0].geometry.height, 55);
}

#[test]
fn set_shell_scale_persists_scale_across_restart() {
    let path = fixture_path("set-shell-scale-persist");
    std::fs::write(&path, "").expect("write settings fixture");
    let mut host = host_at(&path, 100);
    host.start().expect("host starts");
    let revision_before = host.settings_snapshot().revision;
    let generation = display_generation(&mut host);
    let changed = host
        .set_shell_scale(&OutputId::new("default"), 125, generation)
        .expect("shell scale applies");
    assert!(changed);
    assert_eq!(
        host.settings_snapshot().revision,
        revision_before,
        "scale persistence must not make Settings clients stale"
    );
    drop(host);

    // A WM restart re-seeds the display snapshot from the settings file, as at first start.
    let mut restarted = host_at(&path, 100);
    let started = restarted.start();
    let persisted = std::fs::read_to_string(&path);
    let _ = std::fs::remove_file(&path);
    started.expect("host restarts");
    assert_eq!(cached_scale(&restarted), Some(125));
    let persisted = persisted.expect("settings file is written");
    assert!(persisted.contains("scale.default=125\n"), "{persisted}");
}

#[test]
fn wayland_scale_persists_only_the_output_key_through_host_path() {
    // Slot 1 output: the Wayland backend writes only its own `wayland-1` key, never `wayland-0`.
    let path = fixture_path("wayland-scale-both-keys");
    std::fs::write(&path, "").expect("write settings fixture");
    let mut display = fake_display(100);
    let mut second = display.outputs[0].clone();
    second.id = OutputId::new("DP-B");
    second.connector = "DP-B".to_owned();
    second.primary = false;
    display.outputs.push(second);
    let mut host = host_wayland(&path, display, &[("default", 0), ("DP-B", 1)]);
    host.start().expect("host starts");
    let generation = display_generation(&mut host);
    let changed = host
        .set_shell_scale(&OutputId::new("DP-B"), 150, generation)
        .expect("shell scale applies");
    host.flush_settings().expect("scale write flushes");
    let persisted = std::fs::read_to_string(&path);
    let _ = std::fs::remove_file(&path);
    assert!(changed);
    let persisted = persisted.expect("settings file is written");
    assert!(persisted.contains("scale.wayland-1=150\n"), "{persisted}");
    assert!(!persisted.contains("scale.wayland-0="), "{persisted}");
    assert!(!persisted.contains("scale.DP-B="), "{persisted}");
}

#[test]
fn wayland_scale_keys_the_primary_by_slot_not_snapshot_position() {
    // A re-plugged primary can sit after a secondary in the snapshot. Its scale must still persist
    // under its slot `wayland-0`, never under the secondary's `wayland-1`.
    let path = fixture_path("wayland-scale-primary-slot");
    std::fs::write(&path, "").expect("write settings fixture");
    let mut display = fake_display(100);
    let mut secondary = display.outputs[0].clone();
    secondary.id = OutputId::new("DP-B");
    secondary.connector = "DP-B".to_owned();
    secondary.primary = false;
    display.outputs.insert(0, secondary);
    let mut host = host_wayland(&path, display, &[("default", 0), ("DP-B", 1)]);
    host.start().expect("host starts");
    let generation = display_generation(&mut host);
    let changed = host
        .set_shell_scale(&OutputId::new("default"), 150, generation)
        .expect("shell scale applies");
    host.flush_settings().expect("scale write flushes");
    let persisted = std::fs::read_to_string(&path);
    let _ = std::fs::remove_file(&path);
    assert!(changed);
    let persisted = persisted.expect("settings file is written");
    assert!(persisted.contains("scale.wayland-0=150\n"), "{persisted}");
    assert!(!persisted.contains("scale.wayland-1="), "{persisted}");
}

#[test]
fn wayland_output_without_a_slot_writes_no_key_and_rolls_back() {
    // Only the primary has a slot. A secondary without one must not write `wayland-0`, and its
    // runtime scale must roll back with the failed persist.
    let path = fixture_path("wayland-scale-no-slot");
    // A blank file is quarantined at startup. Use a valid fixture so this test
    // exercises the missing output slot rather than config recovery.
    std::fs::write(&path, "# settings fixture\n").expect("write settings fixture");
    let mut display = fake_display(100);
    let mut secondary = display.outputs[0].clone();
    secondary.id = OutputId::new("DP-B");
    secondary.connector = "DP-B".to_owned();
    secondary.primary = false;
    display.outputs.push(secondary);
    let mut host = host_wayland(&path, display, &[("default", 0)]);
    host.start().expect("host starts");
    let generation = display_generation(&mut host);
    let result = host.set_shell_scale(&OutputId::new("DP-B"), 150, generation);
    let persisted = std::fs::read_to_string(&path);
    let _ = std::fs::remove_file(&path);
    assert!(result.is_err());
    let persisted = persisted.expect("settings file is readable");
    assert!(!persisted.contains("scale.wayland-0="), "{persisted}");
    let secondary_scale = host.cached_display_snapshot().and_then(|snapshot| {
        snapshot
            .outputs
            .iter()
            .find(|output| output.id == OutputId::new("DP-B"))
            .map(|output| output.shell_scale_percent)
    });
    assert_eq!(secondary_scale, Some(100));
}

#[test]
fn arbitrary_five_percent_scales_survive_restart() {
    for scale in [105_u16, 135, 195, 200] {
        let path = fixture_path(&format!("scale-restart-{scale}"));
        let mut host = host_at(&path, 100);
        host.start().expect("start");
        let generation = display_generation(&mut host);
        assert!(
            host.set_shell_scale(&OutputId::new("default"), scale, generation)
                .expect("scale")
        );
        drop(host);
        let mut next = host_at(&path, 100);
        next.start().expect("restart");
        assert_eq!(cached_scale(&next), Some(scale));
        let _ = std::fs::remove_file(&path);
    }
}

#[test]
fn failed_shell_scale_persistence_is_surfaced_by_flush() {
    // The settings parent becomes a regular file after start, so persistence cannot create it.
    let dir = fixture_path("scale-rollback-dir");
    std::fs::create_dir_all(&dir).expect("create settings dir");
    let path = dir.join("settings.conf");
    let mut host = host_at(&path, 100);
    host.start().expect("host starts");
    std::fs::remove_dir_all(&dir).expect("remove settings dir");
    std::fs::write(&dir, "").expect("replace settings dir with a file");

    // The scale write is debounced on the writer thread, so the set itself succeeds and the failed
    // write is reported by the next flush.
    let generation = display_generation(&mut host);
    assert!(
        host.set_shell_scale(&OutputId::new("default"), 125, generation)
            .expect("debounced scale is accepted")
    );
    let error = host
        .flush_settings()
        .expect_err("persistence failure is surfaced by the flush");
    assert_eq!(error.code, ErrorCode::IoFailure);
    let _ = std::fs::remove_file(&dir);
}

#[test]
fn greeter_start_ignores_the_user_settings_file() {
    let path = fixture_path("greeter-ignores-user-file");
    std::fs::write(&path, "scale.default=125\n").expect("write settings fixture");
    let mut host = host_at(&path, 100).with_greeter_mode(true);
    let started = host.start();
    let persisted = std::fs::read_to_string(&path);
    let _ = std::fs::remove_file(&path);
    started.expect("greeter host starts");
    assert_eq!(cached_scale(&host), Some(100));
    assert_eq!(
        persisted.expect("fixture left in place"),
        "scale.default=125\n"
    );
}

#[test]
fn greeter_refuses_to_save_settings() {
    let path = fixture_path("greeter-refuses-save");
    std::fs::write(&path, "").expect("write settings fixture");
    let mut host = host_at(&path, 100).with_greeter_mode(true);
    host.start().expect("greeter host starts");
    let generation = display_generation(&mut host);
    let saved = host.set_shell_scale(&OutputId::new("default"), 125, generation);
    let persisted = std::fs::read_to_string(&path);
    let _ = std::fs::remove_file(&path);
    assert!(saved.is_err(), "a greeter save must be refused");
    assert_eq!(cached_scale(&host), Some(100));
    assert_eq!(persisted.expect("fixture still readable"), "");
}

#[test]
fn user_host_still_loads_the_settings_file_by_default() {
    let path = fixture_path("user-host-loads-file");
    std::fs::write(&path, "scale.default=125\n").expect("write settings fixture");
    let mut host = host_at(&path, 100).with_greeter_mode(false);
    let started = host.start();
    let _ = std::fs::remove_file(&path);
    started.expect("user host starts");
    assert_eq!(cached_scale(&host), Some(125));
}

fn fixture_path(name: &str) -> PathBuf {
    let path =
        std::env::temp_dir().join(format!("flamewm-host-{name}-{}.conf", std::process::id()));
    let _ = std::fs::remove_file(&path);
    path
}

fn host_with_display(path: &std::path::Path, display: DisplaySnapshot) -> PlatformHost<FakeEngine> {
    PlatformHost::new(
        FakeEngine {
            display,
            reverted: Vec::new(),
            windows: Vec::new(),
            workspace_count: None,
            wayland_slots: None,
        },
        path.to_path_buf(),
    )
}

/// A host whose backend keys scales by the given `(output, slot)` pairs, as the Wayland backend does.
fn host_wayland(
    path: &std::path::Path,
    display: DisplaySnapshot,
    slots: &[(&str, usize)],
) -> PlatformHost<FakeEngine> {
    let mut host = host_with_display(path, display);
    host.engine.wayland_slots = Some(
        slots
            .iter()
            .map(|(output, slot)| ((*output).to_owned(), *slot))
            .collect(),
    );
    host
}

fn host_at(path: &std::path::Path, scale: u16) -> PlatformHost<FakeEngine> {
    host_with_display(path, fake_display(scale))
}

fn display_generation(host: &mut PlatformHost<FakeEngine>) -> u64 {
    host.display_snapshot()
        .expect("display snapshot")
        .generation
}

fn cached_scale(host: &PlatformHost<FakeEngine>) -> Option<u16> {
    host.cached_display_snapshot().and_then(|snapshot| {
        snapshot
            .outputs
            .first()
            .map(|output| output.shell_scale_percent)
    })
}

/// Starts a host on `path` and grabs its effective shortcut set, as a WM restart would.
fn started_hotkey_host(path: &std::path::Path) -> PlatformHost<FakeEngine> {
    let mut host = host_at(path, 100);
    host.start().expect("host starts");
    host.commit_startup_shortcuts().expect("startup grabs");
    host
}

// CONTRACT-REGRESSION: a Panels.SetEdge value persists across a WM restart (docs/TODO.md taskbar
// edge persistence) without moving the settings revision, so open Settings clients stay current.
// TRIGGER: set the top edge, drop the host, start a fresh host from the same settings file.
// OBSERVABLE: the reloaded panel reports Top and the settings file holds panel.edge.default=top.
// MUTATION: skip persist_panel_edge or the startup seed and the reloaded panel reports Bottom.
#[test]
fn set_panel_edge_persists_edge_across_restart_without_settings_revision_bump() {
    let path = fixture_path("panel-edge-persist");
    std::fs::write(&path, "").expect("write settings fixture");
    let mut host = host_at(&path, 100);
    host.start().expect("host starts");
    let settings_revision = host.settings_snapshot().revision;
    let panels_revision = host.panels_snapshot().revision;
    host.set_panel_edge(&OutputId::new("default"), PanelEdge::Top, panels_revision)
        .expect("edge applies");
    assert_eq!(host.settings_snapshot().revision, settings_revision);
    drop(host);

    let persisted = std::fs::read_to_string(&path).expect("edge is persisted");
    assert!(
        persisted.contains("panel.edge.default=top\n"),
        "{persisted}"
    );
    let mut restarted = host_at(&path, 100);
    restarted.start().expect("restart starts");
    assert_eq!(restarted.panels_snapshot().panels[0].edge, PanelEdge::Top);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn panel_edge_persists_across_output_disconnect_reconnect() {
    let path = fixture_path("panel-edge-hotplug");
    std::fs::write(&path, "").expect("create settings fixture");
    let mut host = host_at(&path, 100);
    host.start().expect("host starts");
    host.set_panel_edge(
        &OutputId::new("default"),
        PanelEdge::Top,
        host.panels_snapshot().revision,
    )
    .expect("persist panel edge");
    let original = host.cached_display_snapshot().expect("displays cached");
    let mut disconnected = original.clone();
    disconnected.outputs[0].connected = false;
    disconnected.outputs[0].geometry = Rect::default();
    assert!(
        host.resync_panels_for_displays(&disconnected)
            .expect("detach")
    );
    assert_eq!(host.panels_snapshot().panels, []);
    assert!(
        host.resync_panels_for_displays(&original)
            .expect("reattach")
    );
    let panels = host.panels_snapshot();
    let panel = &panels.panels[0];
    assert_eq!(panel.edge, PanelEdge::Top);
    // Classic (the product default) sits flush on the top edge, so no floating margin.
    assert_eq!(panel.geometry.y, 0);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn shortcut_revision_matches_snapshot_revision_and_moves_on_commit() {
    let path = fixture_path("hotkey-revision");
    let mut host = started_hotkey_host(&path);
    let before = host.shortcut_revision();
    assert_eq!(before, host.shortcut_snapshot().revision);
    host.clear_shortcut(ACTION_TOGGLE_START_MENU, before)
        .expect("clear applies");
    assert_eq!(host.shortcut_revision(), host.shortcut_snapshot().revision);
    assert!(
        host.shortcut_revision() > before,
        "a committed clear must bump the revision the DBus signal carries"
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
fn cleared_hotkey_persists_and_stays_unassigned_after_restart() {
    let path = fixture_path("hotkey-clear");
    let mut host = started_hotkey_host(&path);
    let revision = host.shortcut_snapshot().revision;
    host.clear_shortcut(ACTION_TOGGLE_START_MENU, revision)
        .expect("clear applies");
    // Idempotent: clearing an already-unassigned action succeeds without a new revision.
    host.clear_shortcut(ACTION_TOGGLE_START_MENU, revision + 1)
        .expect("repeated clear applies");
    let persisted = std::fs::read_to_string(&path).expect("clear is persisted");
    assert!(
        persisted.contains("hotkey.ToggleStartMenu=\n"),
        "{persisted}"
    );

    let reloaded = started_hotkey_host(&path);
    assert_eq!(
        reloaded
            .shortcut_snapshot()
            .bindings
            .get(ACTION_TOGGLE_START_MENU),
        Some(&KeyBinding::unassigned())
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
fn set_shortcut_persists_binding_across_restart() {
    let path = fixture_path("hotkey-set");
    let mut host = started_hotkey_host(&path);
    let revision = host.shortcut_snapshot().revision;
    host.set_shortcut(ACTION_WINDOW_CLOSE, "Super+F8", revision)
        .expect("set applies");
    let persisted = std::fs::read_to_string(&path).expect("set is persisted");
    assert!(
        persisted.contains("hotkey.WindowClose=Super+F8\n"),
        "{persisted}"
    );

    let reloaded = started_hotkey_host(&path);
    assert_eq!(
        reloaded
            .shortcut_snapshot()
            .bindings
            .get(ACTION_WINDOW_CLOSE),
        Some(&KeyBinding::assigned("Super+F8"))
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
fn transferred_shortcut_keeps_the_previous_owner_unassigned_after_restart() {
    let path = fixture_path("hotkey-transfer");
    let mut host = started_hotkey_host(&path);
    let revision = host.shortcut_revision();
    host.set_shortcut(ACTION_WINDOW_CLOSE, "Super+F8", revision)
        .expect("assign first owner");
    let revision = host.shortcut_revision();
    host.set_shortcut(ACTION_TOGGLE_START_MENU, "Super+F8", revision)
        .expect("transfer to second owner");
    let live = host.shortcut_snapshot().bindings;
    assert_eq!(
        live.get(ACTION_WINDOW_CLOSE),
        Some(&KeyBinding::unassigned())
    );
    assert_eq!(
        live.get(ACTION_TOGGLE_START_MENU),
        Some(&KeyBinding::assigned("Super+F8"))
    );
    let reloaded = started_hotkey_host(&path);
    assert_eq!(reloaded.shortcut_snapshot().bindings, live);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn reset_shortcut_removes_persisted_override_and_restores_default() {
    let path = fixture_path("hotkey-reset");
    std::fs::write(&path, "hotkey.WindowClose=Super+F8\n").expect("write override fixture");
    let mut host = started_hotkey_host(&path);
    assert_eq!(
        host.shortcut_snapshot().bindings.get(ACTION_WINDOW_CLOSE),
        Some(&KeyBinding::assigned("Super+F8"))
    );
    let revision = host.shortcut_snapshot().revision;
    host.reset_shortcut(ACTION_WINDOW_CLOSE, revision)
        .expect("reset applies");
    let persisted = std::fs::read_to_string(&path).expect("reset is persisted");
    assert!(!persisted.contains("hotkey.WindowClose="), "{persisted}");

    let reloaded = started_hotkey_host(&path);
    let defaults = ShortcutRegistry::default();
    assert_eq!(
        reloaded
            .shortcut_snapshot()
            .bindings
            .get(ACTION_WINDOW_CLOSE),
        defaults.binding(ACTION_WINDOW_CLOSE)
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
fn stale_hotkey_revision_is_refused_without_persisting() {
    let path = fixture_path("hotkey-stale");
    let mut host = started_hotkey_host(&path);
    let stale = host.shortcut_snapshot().revision + 1;
    let error = host
        .clear_shortcut(ACTION_TOGGLE_START_MENU, stale)
        .expect_err("stale revision is refused");
    assert_eq!(error.code, ErrorCode::StaleRevision);
    assert!(!path.exists());
    assert!(host.shortcut_snapshot().bindings[ACTION_TOGGLE_START_MENU].is_assigned());
}

#[test]
fn failed_hotkey_persistence_rolls_back_the_shortcut_mutation() {
    // The settings parent becomes a regular file after start, so persistence cannot create it.
    let dir = fixture_path("hotkey-rollback-dir");
    std::fs::create_dir_all(&dir).expect("create settings dir");
    let path = dir.join("settings.conf");
    let mut host = started_hotkey_host(&path);
    let before = host.shortcut_snapshot();
    std::fs::remove_dir_all(&dir).expect("remove settings dir");
    std::fs::write(&dir, "").expect("replace settings dir with a file");

    let error = host
        .clear_shortcut(ACTION_TOGGLE_START_MENU, before.revision)
        .expect_err("persistence failure is surfaced");
    assert_ne!(error.code, ErrorCode::StaleRevision);
    assert_eq!(host.shortcut_snapshot(), before);
    let _ = std::fs::remove_file(&dir);
}

// REGRESSION: the snapshot's occupancy is filled from the cached window list (sticky windows excluded),
// so the pager and GetWorkspaces agree with the window state the WM refreshed.
#[test]
fn workspace_snapshot_fills_occupancy_from_cached_windows() {
    use flamewm_api::ids::{DesktopAppId, WindowRef, WorkspaceRef};
    use flamewm_api::window::WindowState;

    fn window_on(index: i32, id: u64) -> WindowSnapshot {
        WindowSnapshot {
            reference: WindowRef::new(id, 1),
            title: String::new(),
            app_id: DesktopAppId::default(),
            outer_geometry: Rect::new(0, 0, 10, 10),
            restore_geometry: Rect::new(0, 0, 10, 10),
            state: WindowState::Normal,
            sticky: index < 0,
            focused: false,
            workspace: WorkspaceRef::new(index, 1),
            output: OutputId::new("default"),
            state_generation: 1,
            unresponsive: false,
            skip_taskbar: false,
            attention: false,
        }
    }

    let path = fixture_path("workspace-occupancy");
    let mut host = host_at(&path, 100);
    host.engine_mut().workspace_count = Some(3);
    host.engine_mut().windows = vec![
        window_on(0, 1),
        window_on(2, 2),
        window_on(2, 3),
        window_on(-1, 4),
    ];
    assert!(host.refresh_windows().expect("refresh"));
    let snapshot = host.workspace_snapshot().expect("snapshot");
    assert_eq!(snapshot.occupancy, vec![1, 0, 2]);
}

#[test]
fn dock_auto_hide_toggle_flips_the_setting_against_the_current_revision() {
    let with_value = |value: Option<bool>, revision: u64| {
        let mut snapshot = SettingsSnapshot::new(revision);
        if let Some(value) = value {
            snapshot
                .values
                .insert("dock.autoHide".to_owned(), SettingValue::Boolean(value));
        }
        snapshot
    };

    // A missing key counts as the default (on), so the toggle turns it off.
    let from_default = dock_auto_hide_transaction(&with_value(None, 7));
    assert_eq!(from_default.expected_revision, 7);
    assert_eq!(from_default.changes[0].key, "dock.autoHide");
    assert_eq!(
        from_default.changes[0].value,
        Some(SettingValue::Boolean(false))
    );

    let turned_on = dock_auto_hide_transaction(&with_value(Some(false), 8));
    assert_eq!(
        turned_on.changes[0].value,
        Some(SettingValue::Boolean(true))
    );
}

#[test]
fn start_falls_back_to_defaults_for_non_utf8_settings_file() {
    let path = fixture_path("non-utf8");
    std::fs::write(&path, b"revision=\xff\xfe\x00\nscale.default=125\n").expect("write fixture");
    let mut host = host_at(&path, 100);
    let started = host.start();
    let _ = std::fs::remove_file(&path);
    started.expect("corrupt settings must not abort host start");
    assert_eq!(cached_scale(&host), Some(100));
}

#[test]
fn start_falls_back_to_defaults_for_malformed_settings_value() {
    let path = fixture_path("malformed-value");
    std::fs::write(&path, "scale.default=not-a-number\n").expect("write fixture");
    let mut host = host_at(&path, 100);
    let started = host.start();
    let _ = std::fs::remove_file(&path);
    started.expect("malformed settings must not abort host start");
    assert_eq!(cached_scale(&host), Some(100));
}

#[test]
fn settings_notice_falls_back_to_the_per_user_log() {
    let no_home: Option<&Path> = None;
    assert_eq!(
        super::settings_notice_log(1234, None, no_home),
        PathBuf::from("/tmp/flamewm-session-1234.log")
    );
    assert_eq!(
        super::settings_notice_log(1234, Some(OsStr::new("")), no_home),
        PathBuf::from("/tmp/flamewm-session-1234.log")
    );
    let home = Path::new("/home/alice");
    assert_eq!(
        super::settings_notice_log(1234, None, Some(home)),
        PathBuf::from("/home/alice/.local/state/flamewm/session.log")
    );
}

#[test]
fn clipboard_remove_drops_the_listed_entry_and_refuses_unknown_or_repeated_ids() {
    use flamewm_api::clipboard::{ClipboardHistoryEntry, ClipboardRequest};

    let path = fixture_path("clipboard-remove");
    let mut host = host_with_display(&path, fake_display(100));
    let entry = |id: u64| ClipboardHistoryEntry {
        id,
        preview: format!("entry {id}"),
        len: 7,
    };
    host.set_clipboard_history(vec![entry(3), entry(5)]);

    host.request_clipboard_remove(5)
        .expect("listed id is removed");
    let listed: Vec<u64> = host
        .clipboard_history_snapshot()
        .iter()
        .map(|e| e.id)
        .collect();
    assert_eq!(listed, vec![3], "the listing drops the entry at once");
    assert_eq!(
        host.take_clipboard_request(),
        Some(ClipboardRequest::Remove(5))
    );
    assert_eq!(host.take_clipboard_request(), None);

    let repeat = host
        .request_clipboard_remove(5)
        .expect_err("a removed id is unknown");
    assert_eq!(repeat.code, ErrorCode::NotFound);
    let unknown = host
        .request_clipboard_remove(9)
        .expect_err("an unlisted id is refused");
    assert_eq!(unknown.code, ErrorCode::NotFound);
    let select = host
        .request_clipboard_select(5)
        .expect_err("a removed id cannot be selected");
    assert_eq!(select.code, ErrorCode::NotFound);
    assert_eq!(
        host.take_clipboard_request(),
        None,
        "refused calls queue nothing"
    );
}
