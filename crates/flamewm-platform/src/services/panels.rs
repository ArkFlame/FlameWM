use std::collections::BTreeSet;

use flamewm_api::display::DisplaySnapshot;
use flamewm_api::panels::{
    PanelSnapshot, PanelsSnapshot, TaskEntry as ApiTaskEntry, TaskEntryKind as ApiTaskEntryKind,
};
use flamewm_api::window::WindowSnapshot;
use flamewm_api::{
    DesktopAppId, ErrorCode, FlameError, FlameResult, OutputId, PanelEdge, Rect, TaskEntryId,
};

use crate::panel::{OutputPanel, PanelManager, StartController, TaskbarFrame};
use crate::scale::{effective_scale, scale_value};
use crate::task::{TaskEntryKind, TaskStrip};

/// Convert desktop-layout coordinates to native X pixels. UI scale controls bar
/// thickness separately; it must not rescale the desktop layout a second time.
fn physical_rect(rect: Rect, scale_percent: u16) -> Rect {
    let scale = |value: i32| scale_value(value, effective_scale(scale_percent));
    Rect::new(
        scale(rect.x),
        scale(rect.y),
        scale(rect.width),
        scale(rect.height),
    )
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct PanelService {
    manager: PanelManager,
    start: StartController,
    tasks: TaskStrip,
    revision: u64,
}

impl PanelService {
    /// Read-only: output currently holding the pointer, if known. Not yet consumed by the shell.
    #[must_use]
    pub fn pointer_output(&self) -> Option<&OutputId> {
        self.manager.pointer_output()
    }

    #[must_use]
    pub fn manager(&self) -> &PanelManager {
        &self.manager
    }

    #[must_use]
    pub fn work_area_view(&self) -> Vec<(OutputId, flamewm_api::Rect, flamewm_api::Rect, bool)> {
        self.manager
            .panels()
            .map(|panel| {
                (
                    panel.output.clone(),
                    flamewm_api::panels::logical_rect(
                        panel.output_rect,
                        panel.coordinate_scale_percent,
                    ),
                    flamewm_api::panels::logical_rect(
                        panel.work_area(),
                        panel.coordinate_scale_percent,
                    ),
                    self.manager.primary_output() == Some(&panel.output),
                )
            })
            .collect()
    }

    #[must_use]
    pub fn tasks(&self) -> &TaskStrip {
        &self.tasks
    }

    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision.max(1)
    }

    pub fn sync_outputs(&mut self, displays: &DisplaySnapshot) -> bool {
        self.sync_outputs_with_coordinate_scale(displays, 100)
    }

    /// Reconcile layout coordinates using the backend's native pixel scale.
    pub fn sync_outputs_with_coordinate_scale(
        &mut self,
        displays: &DisplaySnapshot,
        coordinate_scale: u16,
    ) -> bool {
        // Detect a change from the mutation counters instead of cloning the whole panel map
        // (ids, rects and taskbar frames) just to compare it afterwards.
        let generation_before = self.manager.generation();
        let primary_before = self.manager.primary_output().cloned();
        let connected = displays
            .outputs
            .iter()
            .filter(|output| output.connected && output.geometry.is_valid())
            .collect::<Vec<_>>();
        let desired_ids = connected
            .iter()
            .map(|output| &output.id)
            .collect::<BTreeSet<_>>();

        for output in self.manager.outputs() {
            if !desired_ids.contains(&&output) {
                self.manager.remove_output(&output);
                self.start.output_removed(&output);
            }
        }
        for output in &connected {
            let (edge, logical_size, frame, taskbar_enabled) =
                self.manager.panel(&output.id).map_or(
                    (PanelEdge::Bottom, 44, TaskbarFrame::default(), true),
                    |panel| {
                        (
                            panel.edge,
                            panel.logical_size,
                            panel.frame,
                            panel.taskbar_enabled,
                        )
                    },
                );
            let mut panel = OutputPanel::new(
                output.id.clone(),
                physical_rect(output.geometry, coordinate_scale),
                edge,
                output.shell_scale_percent,
            );
            panel.coordinate_scale_percent = effective_scale(coordinate_scale);
            panel.set_logical_size(logical_size);
            panel.frame = frame;
            panel.taskbar_enabled = taskbar_enabled;
            self.manager.upsert_output(panel);
        }

        let primary = connected
            .iter()
            .find(|output| output.primary)
            .or_else(|| connected.first())
            .map(|output| output.id.clone());
        self.manager.set_primary_output(primary);

        // Every panel mutation bumps the manager generation and primary has its own compare.
        let changed = self.manager.generation() != generation_before
            || self.manager.primary_output() != primary_before.as_ref();
        if changed {
            self.bump_revision();
        }
        changed
    }

    pub fn set_edge(
        &mut self,
        output: &OutputId,
        edge: PanelEdge,
        expected_revision: u64,
    ) -> FlameResult<()> {
        self.require_revision(expected_revision)?;
        let panel = self
            .manager
            .panel_mut(output)
            .ok_or_else(|| FlameError::new(ErrorCode::NotFound, "panel output not found"))?;
        if panel.edge == edge {
            return Ok(());
        }
        panel.edge = edge;
        self.bump_revision();
        Ok(())
    }

    pub fn set_size(
        &mut self,
        output: &OutputId,
        logical_size: u16,
        expected_revision: u64,
    ) -> FlameResult<()> {
        self.require_revision(expected_revision)?;
        let panel = self
            .manager
            .panel_mut(output)
            .ok_or_else(|| FlameError::new(ErrorCode::NotFound, "panel output not found"))?;
        if !(34..=72).contains(&logical_size) {
            return Err(FlameError::new(
                ErrorCode::InvalidArgument,
                "panel size must be 34..72",
            ));
        }
        // `set_logical_size` reports success for any in-range value, so an unchanged size
        // must be filtered here or a no-op would still move the revision.
        if panel.logical_size == logical_size {
            return Ok(());
        }
        if !panel.set_logical_size(logical_size) {
            return Ok(());
        }
        self.bump_revision();
        Ok(())
    }

    /// Reconcile every live output with the persisted taskbar height owned by
    /// the settings service. Panel geometry and its revision remain owned here.
    pub fn reconcile_taskbar_height(&mut self, logical_size: u16) -> bool {
        self.reconcile_panels(|panel| {
            panel.logical_size != logical_size && panel.set_logical_size(logical_size)
        })
    }

    /// Reconcile every live output with the persisted taskbar style, margin and radius.
    pub fn reconcile_taskbar_frame(&mut self, frame: TaskbarFrame) -> bool {
        self.reconcile_panels(|panel| {
            if panel.frame == frame {
                false
            } else {
                panel.frame = frame;
                true
            }
        })
    }

    /// Reconcile every live output with `taskbar.enabled`. False drops the taskbar's reserve.
    pub fn reconcile_taskbar_enabled(&mut self, enabled: bool) -> bool {
        self.reconcile_panels(|panel| {
            if panel.taskbar_enabled == enabled {
                false
            } else {
                panel.taskbar_enabled = enabled;
                true
            }
        })
    }

    fn reconcile_panels(&mut self, mut apply: impl FnMut(&mut OutputPanel) -> bool) -> bool {
        // Each applier reports its own change, so no full copy of the panel map is needed.
        let mut changed = false;
        for panel in self.manager.panels_mut() {
            changed |= apply(panel);
        }
        if changed {
            self.bump_revision();
        }
        changed
    }

    pub fn toggle_start(&mut self) -> bool {
        self.start.toggle(self.manager.active_output())
    }

    pub fn close_start(&mut self) {
        self.start.close();
    }

    pub fn reconcile_windows(&mut self, windows: &[WindowSnapshot]) -> bool {
        let live = windows
            .iter()
            .map(|window| (&window.app_id, window.reference))
            .collect::<Vec<_>>();
        let changed = self.tasks.reconcile_live_borrowed(&live);
        if changed {
            self.bump_revision();
        }
        changed
    }

    pub fn pin_app(&mut self, app: DesktopAppId, expected_revision: u64) -> FlameResult<bool> {
        self.mutate_tasks(expected_revision, |tasks| tasks.pin_app(app))
    }

    pub fn unpin_app(&mut self, app: &DesktopAppId, expected_revision: u64) -> FlameResult<bool> {
        self.mutate_tasks(expected_revision, |tasks| tasks.unpin_app(app))
    }

    pub fn reorder_entry(
        &mut self,
        entry_id: &TaskEntryId,
        to: usize,
        expected_revision: u64,
    ) -> FlameResult<bool> {
        self.require_revision(expected_revision)?;
        let Some(from) = self
            .tasks
            .current_ids()
            .iter()
            .position(|id| id == entry_id)
        else {
            return Err(FlameError::new(
                ErrorCode::NotFound,
                "task entry no longer exists",
            ));
        };
        if to >= self.tasks.entries().len() {
            return Err(FlameError::new(
                ErrorCode::InvalidArgument,
                "task insertion index is invalid",
            ));
        }
        self.mutate_tasks(expected_revision, |tasks| {
            tasks.reorder_on_release(from, to)
        })
    }

    #[must_use]
    pub fn snapshot(&self) -> PanelsSnapshot {
        let primary = self.manager.primary_output();
        let mut panels: Vec<PanelSnapshot> = self
            .manager
            .panels()
            .map(|panel| PanelSnapshot {
                output: panel.output.clone(),
                edge: panel.edge,
                logical_size: panel.logical_size,
                visible: true,
                // Device px, as the taskbar's CSS width and floating gap expect.
                geometry: panel.panel_rect(),
                window: panel.window_rect(),
            })
            .collect();
        // The manager is keyed by connector name, so its order is not the display primary.
        // The shell reads `panels[0]` as the primary (dock, startup popups, work area), so
        // the RandR primary goes first; the stable sort keeps the rest in key order.
        panels.sort_by_key(|panel| primary != Some(&panel.output));
        let tasks = self
            .tasks
            .entries()
            .iter()
            .enumerate()
            .map(|(order_index, entry)| ApiTaskEntry {
                id: entry.id(),
                app_id: entry.app.clone(),
                kind: match entry.kind {
                    TaskEntryKind::Pinned { window } => ApiTaskEntryKind::PinnedSlot { window },
                    TaskEntryKind::Window { window } => ApiTaskEntryKind::Window { window },
                },
                order_index,
            })
            .collect();
        PanelsSnapshot {
            revision: self.revision(),
            panels,
            tasks,
            pinned_apps: self.tasks.pinned_apps(),
        }
    }

    fn require_revision(&self, expected: u64) -> FlameResult<()> {
        if expected == self.revision() {
            Ok(())
        } else {
            Err(FlameError::new(
                ErrorCode::StaleRevision,
                "panel revision is stale",
            ))
        }
    }

    /// Checks `expected_revision`, applies `mutate` to the task strip, and bumps the revision only when
    /// `mutate` reports a change.
    fn mutate_tasks(
        &mut self,
        expected_revision: u64,
        mutate: impl FnOnce(&mut TaskStrip) -> bool,
    ) -> FlameResult<bool> {
        self.require_revision(expected_revision)?;
        let changed = mutate(&mut self.tasks);
        if changed {
            self.bump_revision();
        }
        Ok(changed)
    }

    fn bump_revision(&mut self) {
        self.revision = self.revision().saturating_add(1);
    }
}

#[cfg(test)]
mod tests {
    use flamewm_api::display::{DisplaySnapshot, OutputSnapshot};
    use flamewm_api::{ModeId, OutputId, Rect};

    use super::PanelService;

    #[test]
    fn attached_but_disabled_crtc_cannot_create_phantom_panel() {
        let mut service = PanelService::default();
        let output = |name: &str, x: i32, w: i32, primary: bool| OutputSnapshot {
            id: OutputId::new(name),
            connector: name.to_owned(),
            edid_identity: String::new(),
            connected: true,
            primary,
            geometry: Rect::new(x, 0, w, if w == 0 { 0 } else { 1080 }),
            current_mode: ModeId(u64::from(w != 0)),
            modes: Vec::new(),
            shell_scale_percent: 100,

            rotation: flamewm_api::display::Rotation::Normal,
        };
        let first = DisplaySnapshot {
            generation: 1,
            outputs: vec![output("DP-1", 0, 1920, true), output("HDMI-1", 0, 0, false)],
            pending: None,
        };
        assert!(service.sync_outputs(&first));
        assert_eq!(service.snapshot().panels.len(), 1);
        assert!(service.manager().panel(&OutputId::new("HDMI-1")).is_none());
        let second = DisplaySnapshot {
            generation: 2,
            outputs: vec![
                output("DP-1", 0, 1920, true),
                output("HDMI-1", 1920, 1920, false),
            ],
            pending: None,
        };
        assert!(service.sync_outputs(&second));
        assert_eq!(service.snapshot().panels.len(), 2);
        let third = DisplaySnapshot {
            generation: 3,
            outputs: vec![output("DP-1", 0, 1920, true), output("HDMI-1", 0, 0, false)],
            pending: None,
        };
        assert!(service.sync_outputs(&third));
        assert_eq!(service.snapshot().panels.len(), 1);
    }

    #[test]
    fn randr_primary_panel_leads_the_snapshot_regardless_of_connector_name() {
        // Key order puts "DP-1" before "eDP-1", but the shell treats panels[0] as primary.
        let mut service = PanelService::default();
        let output = |name: &str, x: i32, primary: bool| OutputSnapshot {
            id: OutputId::new(name),
            connector: name.to_owned(),
            edid_identity: String::new(),
            connected: true,
            primary,
            geometry: Rect::new(x, 0, 1920, 1080),
            current_mode: ModeId(1),
            modes: Vec::new(),
            shell_scale_percent: 100,
            rotation: flamewm_api::display::Rotation::Normal,
        };
        assert!(service.sync_outputs(&DisplaySnapshot {
            generation: 1,
            outputs: vec![output("DP-1", 0, false), output("eDP-1", 1920, true)],
            pending: None,
        }));
        let ids: Vec<OutputId> = service
            .snapshot()
            .panels
            .iter()
            .map(|panel| panel.output.clone())
            .collect();
        assert_eq!(ids, vec![OutputId::new("eDP-1"), OutputId::new("DP-1")]);
    }

    #[test]
    fn legacy_xephyr_root_without_randr_mode_still_has_a_panel() {
        // A nested X server can have a real drawable root but no mode ID.
        // Rejecting mode 0 here removed FlameWM's entire shell in Xephyr.
        let mut service = PanelService::default();
        assert!(service.sync_outputs(&DisplaySnapshot {
            generation: 1,
            outputs: vec![OutputSnapshot {
                id: OutputId::new("default"),
                connector: "default".to_owned(),
                edid_identity: String::new(),
                connected: true,
                primary: true,
                geometry: Rect::new(0, 0, 1350, 641),
                current_mode: ModeId(0),
                modes: Vec::new(),
                shell_scale_percent: 100,

                rotation: flamewm_api::display::Rotation::Normal,
            }],
            pending: None,
        }));
        let panel = &service.snapshot().panels[0];
        assert_eq!(panel.output, OutputId::new("default"));
        assert_eq!(panel.geometry, Rect::new(0, 597, 1350, 44));
    }

    #[test]
    fn disconnected_or_geometryless_modes_never_create_panels() {
        let mut service = PanelService::default();
        let output = |name: &str, connected: bool, geometry: Rect| OutputSnapshot {
            id: OutputId::new(name),
            connector: name.to_owned(),
            edid_identity: String::new(),
            connected,
            primary: false,
            geometry,
            current_mode: ModeId(0),
            modes: Vec::new(),
            shell_scale_percent: 100,

            rotation: flamewm_api::display::Rotation::Normal,
        };
        assert!(!service.sync_outputs(&DisplaySnapshot {
            generation: 1,
            outputs: vec![
                output("DP-1", true, Rect::new(0, 0, 0, 0)),
                output("HDMI-1", false, Rect::new(0, 0, 1920, 1080)),
            ],
            pending: None,
        }));
        assert_eq!(service.snapshot().panels, []);
    }

    #[test]
    fn persisted_taskbar_height_reconciles_panel_geometry_once() {
        let mut service = PanelService::default();
        service.sync_outputs(&DisplaySnapshot {
            generation: 1,
            outputs: vec![OutputSnapshot {
                id: OutputId::new("eDP-1"),
                connector: "eDP-1".to_owned(),
                edid_identity: "panel".to_owned(),
                connected: true,
                primary: true,
                geometry: Rect::new(0, 0, 1920, 1080),
                current_mode: ModeId(1),
                modes: Vec::new(),
                shell_scale_percent: 100,

                rotation: flamewm_api::display::Rotation::Normal,
            }],
            pending: None,
        });

        assert!(service.reconcile_taskbar_height(52));
        assert_eq!(service.snapshot().panels[0].logical_size, 52);
        assert_eq!(
            service.snapshot().panels[0].geometry,
            Rect::new(0, 1028, 1920, 52)
        );
        assert!(!service.reconcile_taskbar_height(52));
    }

    #[test]
    fn output_scale_converts_panel_thickness_once_and_is_stable_across_syncs() {
        // Output geometry is logical: a 1920x1080 device output at 125% is 1536x864 logical.
        for (scale, thickness, logical) in [
            (100_u16, 44_i32, Rect::new(0, 0, 1920, 1080)),
            (125, 55, Rect::new(0, 0, 1536, 864)),
            (150, 66, Rect::new(0, 0, 1280, 720)),
        ] {
            let displays = DisplaySnapshot {
                generation: 1,
                outputs: vec![OutputSnapshot {
                    id: OutputId::new("eDP-1"),
                    connector: "eDP-1".to_owned(),
                    edid_identity: "panel".to_owned(),
                    connected: true,
                    primary: true,
                    geometry: logical,
                    current_mode: ModeId(1),
                    modes: Vec::new(),
                    shell_scale_percent: scale,

                    rotation: flamewm_api::display::Rotation::Normal,
                }],
                pending: None,
            };
            let mut service = PanelService::default();
            service.sync_outputs_with_coordinate_scale(&displays, scale);
            service.sync_outputs_with_coordinate_scale(&displays, scale);
            let output = OutputId::new("eDP-1");
            let panel = service.manager().panel(&output).expect("panel exists");
            assert_eq!(panel.thickness(), thickness, "scale {scale}");
            assert_eq!(
                panel.work_area(),
                Rect::new(0, 0, 1920, 1080 - thickness),
                "scale {scale}"
            );
        }
    }

    #[test]
    fn native_x11_pixels_and_ui_scale_do_not_scale_monitor_origins_or_widths() {
        let output = |name: &str, rect: Rect, scale| OutputSnapshot {
            id: OutputId::new(name),
            connector: name.to_owned(),
            edid_identity: String::new(),
            connected: true,
            primary: name == "HDMI-0",
            geometry: rect,
            current_mode: ModeId(1),
            modes: Vec::new(),
            shell_scale_percent: scale,
            rotation: flamewm_api::display::Rotation::Normal,
        };
        let displays = DisplaySnapshot {
            generation: 1,
            outputs: vec![
                output("VGA-0", Rect::new(0, 0, 1360, 768), 125),
                output("HDMI-0", Rect::new(1360, 0, 1600, 900), 125),
            ],
            pending: None,
        };
        let mut service = PanelService::default();
        assert!(service.sync_outputs_with_coordinate_scale(&displays, 100));
        assert!(!service.sync_outputs_with_coordinate_scale(&displays, 100));
        let panel = service.manager().panel(&OutputId::new("HDMI-0")).unwrap();
        assert_eq!(panel.panel_rect(), Rect::new(1360, 845, 1600, 55));
        assert_eq!(panel.work_area(), Rect::new(1360, 0, 1600, 845));
        let areas = service.work_area_view();
        assert!(
            areas
                .iter()
                .any(|(id, output, work, _)| id.as_str() == "HDMI-0"
                    && *output == Rect::new(1360, 0, 1600, 900)
                    && *work == Rect::new(1360, 0, 1600, 845))
        );
    }

    #[test]
    fn native_coordinate_scale_is_independent_of_each_output_ui_scale() {
        // X runs at 125 (largest scale). A 150% output still gets a 55 X px bar: 44 logical at 125.

        let displays = DisplaySnapshot {
            generation: 1,
            outputs: vec![OutputSnapshot {
                id: OutputId::new("secondary"),
                connector: "secondary".to_owned(),
                edid_identity: String::new(),
                connected: true,
                primary: true,
                geometry: Rect::new(1536, 0, 1280, 720),
                current_mode: ModeId(1),
                modes: Vec::new(),
                shell_scale_percent: 125,
                rotation: flamewm_api::display::Rotation::Normal,
            }],
            pending: None,
        };
        let mut service = PanelService::default();
        service.sync_outputs_with_coordinate_scale(&displays, 125);
        let panel = service
            .manager()
            .panel(&OutputId::new("secondary"))
            .unwrap();
        assert_eq!(panel.panel_rect(), Rect::new(1920, 845, 1600, 55));
        let (_, output, work, _) = service.work_area_view().pop().unwrap();
        assert_eq!(output, Rect::new(1536, 0, 1280, 720));
        assert_eq!(work, Rect::new(1536, 0, 1280, 676));
    }

    #[test]
    fn mixed_125_and_100_outputs_get_the_same_55_px_bar_at_x_scale_125() {
        // Mixed 125%+100%: X runs at 125 (largest). The 100% output is 1280x800 logical, 1600x1000 X px,
        // and its taskbar is 44 logical = 55 X px, the same as the 125% output's bar.
        let output = |id: &str, geometry: Rect, primary: bool, percent: u16| OutputSnapshot {
            id: OutputId::new(id),
            connector: id.to_owned(),
            edid_identity: String::new(),
            connected: true,
            primary,
            geometry,
            current_mode: ModeId(1),
            modes: Vec::new(),
            shell_scale_percent: percent,
            rotation: flamewm_api::display::Rotation::Normal,
        };
        let displays = DisplaySnapshot {
            generation: 1,
            outputs: vec![
                output("primary", Rect::new(0, 0, 1536, 864), true, 125),
                output("virtual", Rect::new(1536, 0, 1280, 800), false, 100),
            ],
            pending: None,
        };
        let mut service = PanelService::default();
        service.sync_outputs_with_coordinate_scale(&displays, 125);
        let primary = service.manager().panel(&OutputId::new("primary")).unwrap();
        let virt = service.manager().panel(&OutputId::new("virtual")).unwrap();
        for panel in [primary, virt] {
            assert_eq!(panel.logical_size, 44);
            assert_eq!(panel.thickness(), 55);
        }
        assert_eq!(primary.panel_rect(), Rect::new(0, 1080 - 55, 1920, 55));
        assert_eq!(virt.panel_rect(), Rect::new(1920, 1000 - 55, 1600, 55));
    }

    #[test]
    fn floating_frame_survives_display_sync_and_reserves_margin() {
        use crate::panel::TaskbarFrame;

        let displays = DisplaySnapshot {
            generation: 1,
            outputs: vec![OutputSnapshot {
                id: OutputId::new("eDP-1"),
                connector: "eDP-1".to_owned(),
                edid_identity: "panel".to_owned(),
                connected: true,
                primary: true,
                geometry: Rect::new(0, 0, 1920, 1080),
                current_mode: ModeId(1),
                modes: Vec::new(),
                shell_scale_percent: 100,

                rotation: flamewm_api::display::Rotation::Normal,
            }],
            pending: None,
        };
        let mut service = PanelService::default();
        service.sync_outputs(&displays);
        let floating = TaskbarFrame {
            floating: true,
            margin: 8,
            radius: 12,
        };
        assert!(service.reconcile_taskbar_frame(floating));
        assert!(!service.reconcile_taskbar_frame(floating));
        service.sync_outputs(&displays);
        let output = OutputId::new("eDP-1");
        let panel = service.manager().panel(&output).expect("panel exists");
        assert_eq!(panel.frame, floating);
        assert_eq!(panel.strut().bottom, 52);
        assert_eq!(panel.work_area(), Rect::new(0, 0, 1920, 1028));
        assert_eq!(panel.panel_rect(), Rect::new(8, 1028, 1904, 44));
    }

    #[test]
    fn disabled_taskbar_drops_the_reserve_and_survives_display_sync() {
        let displays = DisplaySnapshot {
            generation: 1,
            outputs: vec![OutputSnapshot {
                id: OutputId::new("eDP-1"),
                connector: "eDP-1".to_owned(),
                edid_identity: "panel".to_owned(),
                connected: true,
                primary: true,
                geometry: Rect::new(0, 0, 1920, 1080),
                current_mode: ModeId(1),
                modes: Vec::new(),
                shell_scale_percent: 100,

                rotation: flamewm_api::display::Rotation::Normal,
            }],
            pending: None,
        };
        let mut service = PanelService::default();
        service.sync_outputs(&displays);
        assert!(service.reconcile_taskbar_enabled(false));
        assert!(!service.reconcile_taskbar_enabled(false));
        service.sync_outputs(&displays);
        let output = OutputId::new("eDP-1");
        let panel = service.manager().panel(&output).expect("panel exists");
        assert!(!panel.taskbar_enabled);
        assert_eq!(panel.strut().bottom, 0);
        assert_eq!(service.work_area_view()[0].2, Rect::new(0, 0, 1920, 1080));
        assert!(service.reconcile_taskbar_enabled(true));
        let panel = service.manager().panel(&output).expect("panel exists");
        assert_eq!(panel.strut().bottom, 44);
    }

    #[test]
    fn unequal_output_swap_updates_every_panel_and_work_area() {
        use flamewm_api::PanelEdge;
        let make =
            |id: &str, x: i32, y: i32, width: i32, height: i32, primary: bool| OutputSnapshot {
                id: OutputId::new(id),
                connector: id.to_owned(),
                edid_identity: id.to_owned(),
                connected: true,
                primary,
                geometry: Rect::new(x, y, width, height),
                current_mode: ModeId(1),
                modes: Vec::new(),
                shell_scale_percent: 100,

                rotation: flamewm_api::display::Rotation::Normal,
            };
        let mut service = PanelService::default();
        let mut snapshot = DisplaySnapshot {
            generation: 1,
            pending: None,
            outputs: vec![
                make("DP-1", 0, 0, 1920, 1080, true),
                make("HDMI-1", 1920, 0, 2560, 1440, false),
                make("DP-2", 4480, -100, 1200, 1920, false),
            ],
        };
        assert!(service.sync_outputs(&snapshot));
        let before = service.revision();
        service
            .set_edge(&OutputId::new("DP-1"), PanelEdge::Left, before)
            .unwrap();
        service
            .set_edge(
                &OutputId::new("HDMI-1"),
                PanelEdge::Right,
                service.revision(),
            )
            .unwrap();
        service
            .set_edge(&OutputId::new("DP-2"), PanelEdge::Top, service.revision())
            .unwrap();
        snapshot.generation += 1;
        snapshot.outputs[0].geometry = Rect::new(2560, 0, 1920, 1080);
        snapshot.outputs[1].geometry = Rect::new(0, 0, 2560, 1440);
        snapshot.outputs[2].geometry = Rect::new(4480, -100, 1200, 1920);
        snapshot.outputs[0].primary = false;
        snapshot.outputs[1].primary = true;
        assert!(service.sync_outputs(&snapshot));
        let dp = service.manager().panel(&OutputId::new("DP-1")).unwrap();
        assert_eq!(dp.panel_rect(), Rect::new(2560, 0, 44, 1080));
        assert_eq!(dp.work_area(), Rect::new(2604, 0, 1876, 1080));
        let hdmi = service.manager().panel(&OutputId::new("HDMI-1")).unwrap();
        assert_eq!(hdmi.panel_rect(), Rect::new(2516, 0, 44, 1440));
        assert_eq!(hdmi.work_area(), Rect::new(0, 0, 2516, 1440));
        let portrait = service.manager().panel(&OutputId::new("DP-2")).unwrap();
        assert_eq!(portrait.panel_rect(), Rect::new(4480, -100, 1200, 44));
        assert_eq!(portrait.work_area(), Rect::new(4480, -56, 1200, 1876));
        assert_eq!(
            service.manager().primary_output(),
            Some(&OutputId::new("HDMI-1"))
        );
        assert_eq!(service.snapshot().panels.len(), 3);
        assert!(!service.sync_outputs(&snapshot));
    }

    fn contract_output(
        name: &str,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        primary: bool,
    ) -> OutputSnapshot {
        OutputSnapshot {
            id: OutputId::new(name),
            connector: name.to_owned(),
            edid_identity: name.to_owned(),
            connected: true,
            primary,
            geometry: Rect::new(x, y, width, height),
            current_mode: ModeId(1),
            modes: Vec::new(),
            shell_scale_percent: 100,
            rotation: flamewm_api::display::Rotation::Normal,
        }
    }

    fn contract_display(generation: u64, outputs: Vec<OutputSnapshot>) -> DisplaySnapshot {
        DisplaySnapshot {
            generation,
            outputs,
            pending: None,
        }
    }

    fn contract_window(id: u64, generation: u64, app: &str) -> flamewm_api::window::WindowSnapshot {
        flamewm_api::window::WindowSnapshot {
            reference: flamewm_api::WindowRef::new(id, generation),
            title: String::new(),
            app_id: flamewm_api::DesktopAppId(app.to_owned()),
            outer_geometry: Rect::new(0, 0, 800, 600),
            restore_geometry: Rect::new(0, 0, 800, 600),
            state: flamewm_api::window::WindowState::Normal,
            sticky: false,
            focused: false,
            workspace: Default::default(),
            output: OutputId::new("DP-1"),
            state_generation: 0,
            unresponsive: false,
            skip_taskbar: false,
            attention: false,
        }
    }

    /// Runs one mutation under the revision contract. A change to the panel snapshot must move
    /// the revision. A mutation that leaves manager and task state identical must not move it.
    /// A change the snapshot does not carry (primary output, taskbar reserve) may move it.
    fn observe<T>(
        service: &mut PanelService,
        label: &str,
        mutate: impl FnOnce(&mut PanelService) -> T,
    ) -> T {
        let before = service.clone();
        let output = mutate(service);
        if before.snapshot() != service.snapshot() {
            assert_ne!(
                before.revision(),
                service.revision(),
                "{label}: snapshot changed without a revision bump"
            );
        }
        if before.manager == service.manager && before.tasks == service.tasks {
            assert_eq!(
                before.revision(),
                service.revision(),
                "{label}: no-op mutation bumped the revision"
            );
        }
        output
    }

    #[test]
    fn sync_outputs_follows_the_revision_contract() {
        let mut service = PanelService::default();
        let one = contract_display(1, vec![contract_output("DP-1", 0, 0, 1920, 1080, true)]);
        assert!(observe(&mut service, "sync add", |s| s.sync_outputs(&one)));
        assert!(!observe(&mut service, "sync same", |s| s.sync_outputs(&one)));
        let two = contract_display(
            2,
            vec![
                contract_output("DP-1", 0, 0, 1920, 1080, true),
                contract_output("HDMI-1", 1920, 0, 1920, 1080, false),
            ],
        );
        assert!(observe(&mut service, "sync add output", |s| s.sync_outputs(&two)));
        let resized = contract_display(
            3,
            vec![
                contract_output("DP-1", 0, 0, 1920, 1080, true),
                contract_output("HDMI-1", 1920, 0, 2560, 1440, false),
            ],
        );
        assert!(observe(&mut service, "sync geometry", |s| s.sync_outputs(&resized)));
        // Primary is not in the snapshot but is observable through work areas; a bump is correct.
        let primary_flip = contract_display(
            4,
            vec![
                contract_output("DP-1", 0, 0, 1920, 1080, false),
                contract_output("HDMI-1", 1920, 0, 2560, 1440, true),
            ],
        );
        assert!(observe(&mut service, "sync primary", |s| s
            .sync_outputs(&primary_flip)));
        assert!(!observe(&mut service, "sync primary same", |s| s
            .sync_outputs(&primary_flip)));
        assert!(observe(&mut service, "sync remove", |s| s.sync_outputs(&one)));
    }

    #[test]
    fn edge_and_size_mutators_follow_the_revision_contract() {
        let mut service = PanelService::default();
        let display = contract_display(1, vec![contract_output("DP-1", 0, 0, 1920, 1080, true)]);
        observe(&mut service, "sync", |s| s.sync_outputs(&display));
        let out = OutputId::new("DP-1");
        let top = flamewm_api::PanelEdge::Top;
        observe(&mut service, "edge change", |s| {
            s.set_edge(&out, top, s.revision()).unwrap();
        });
        observe(&mut service, "edge same", |s| {
            s.set_edge(&out, top, s.revision()).unwrap();
        });
        observe(&mut service, "size change", |s| {
            s.set_size(&out, 52, s.revision()).unwrap();
        });
        observe(&mut service, "size same", |s| {
            s.set_size(&out, 52, s.revision()).unwrap();
        });
        observe(&mut service, "size out of range", |s| {
            assert!(s.set_size(&out, 80, s.revision()).is_err());
        });
        observe(&mut service, "edge missing output", |s| {
            assert!(
                s.set_edge(&OutputId::new("nope"), top, s.revision())
                    .is_err()
            );
        });
        let stale = service.revision() + 100;
        observe(&mut service, "edge stale revision", |s| {
            assert!(
                s.set_edge(&out, flamewm_api::PanelEdge::Left, stale)
                    .is_err()
            );
        });
    }

    #[test]
    fn reconcile_mutators_follow_the_revision_contract() {
        let mut service = PanelService::default();
        let display = contract_display(1, vec![contract_output("eDP-1", 0, 0, 1920, 1080, true)]);
        observe(&mut service, "sync", |s| s.sync_outputs(&display));
        assert!(observe(&mut service, "height", |s| s.reconcile_taskbar_height(52)));
        assert!(!observe(&mut service, "height same", |s| s
            .reconcile_taskbar_height(52)));
        let floating = crate::panel::TaskbarFrame {
            floating: true,
            margin: 8,
            radius: 12,
        };
        assert!(observe(&mut service, "frame", |s| s
            .reconcile_taskbar_frame(floating)));
        assert!(!observe(&mut service, "frame same", |s| {
            s.reconcile_taskbar_frame(floating)
        }));
        assert!(observe(&mut service, "enabled", |s| s
            .reconcile_taskbar_enabled(false)));
        assert!(!observe(&mut service, "enabled same", |s| {
            s.reconcile_taskbar_enabled(false)
        }));
    }

    #[test]
    fn task_strip_mutators_follow_the_revision_contract() {
        let mut service = PanelService::default();
        let display = contract_display(1, vec![contract_output("DP-1", 0, 0, 1920, 1080, true)]);
        observe(&mut service, "sync", |s| s.sync_outputs(&display));
        let app = |name: &str| flamewm_api::DesktopAppId(name.to_owned());
        assert!(observe(&mut service, "window added", |s| {
            s.reconcile_windows(&[contract_window(1, 1, "a")])
        }));
        assert!(!observe(&mut service, "window same", |s| {
            s.reconcile_windows(&[contract_window(1, 1, "a")])
        }));
        assert!(observe(&mut service, "window generation", |s| {
            s.reconcile_windows(&[contract_window(1, 2, "a")])
        }));
        assert!(observe(&mut service, "pin over window", |s| {
            s.pin_app(app("a"), s.revision()).unwrap()
        }));
        assert!(!observe(&mut service, "pin again", |s| {
            s.pin_app(app("a"), s.revision()).unwrap()
        }));
        assert!(observe(&mut service, "unpin keeps window", |s| {
            s.unpin_app(&app("a"), s.revision()).unwrap()
        }));
        assert!(!observe(&mut service, "unpin again", |s| {
            s.unpin_app(&app("a"), s.revision()).unwrap()
        }));
        assert!(observe(&mut service, "pin empty app", |s| {
            s.pin_app(app("b"), s.revision()).unwrap()
        }));
        assert!(observe(&mut service, "unpin empty app", |s| {
            s.unpin_app(&app("b"), s.revision()).unwrap()
        }));
        assert!(observe(&mut service, "window removed", |s| {
            s.reconcile_windows(&[])
        }));
    }

    #[test]
    fn reorder_mutator_follows_the_revision_contract() {
        let mut service = PanelService::default();
        let display = contract_display(1, vec![contract_output("DP-1", 0, 0, 1920, 1080, true)]);
        observe(&mut service, "sync", |s| s.sync_outputs(&display));
        observe(&mut service, "pin a", |s| {
            s.pin_app(flamewm_api::DesktopAppId("a".to_owned()), s.revision())
                .unwrap()
        });
        observe(&mut service, "pin b", |s| {
            s.pin_app(flamewm_api::DesktopAppId("b".to_owned()), s.revision())
                .unwrap()
        });
        let a = flamewm_api::TaskEntryId::pinned(&flamewm_api::DesktopAppId("a".to_owned()));
        assert!(observe(&mut service, "reorder a to 1", |s| {
            s.reorder_entry(&a, 1, s.revision()).unwrap()
        }));
        assert!(!observe(&mut service, "reorder a to its index", |s| {
            s.reorder_entry(&a, 1, s.revision()).unwrap()
        }));
    }

    #[test]
    fn start_menu_state_is_not_panel_state() {
        let mut service = PanelService::default();
        let display = contract_display(1, vec![contract_output("DP-1", 0, 0, 1920, 1080, true)]);
        observe(&mut service, "sync", |s| s.sync_outputs(&display));
        let revision = service.revision();
        observe(&mut service, "toggle start", |s| {
            s.toggle_start();
        });
        observe(
            &mut service,
            "close start",
            super::PanelService::close_start,
        );
        assert_eq!(service.revision(), revision);
    }
}
