//! Display, work-area and shell-level ports for the X11 desktop adapter.
//!
//! Split from `lib.rs`: the facade keeps connection state, window snapshots,
//! workspace generation, and the window/workspace/input/session/shortcut ports.
//! This module owns `RandR` display snapshots, mode transactions, and the shell
//! ports the X11 adapter does not own. `use super::*` keeps the existing
//! `X11Desktop` helpers and imports in scope; no behaviour or visual result changes.

use super::*;
use flamewm_api::TransactionId;
use flamewm_api::background::BackgroundState;
use x11rb::errors::ReplyError;
use x11rb::protocol::randr::{self, ConnectionExt as RandrConnectionExt};

impl MainLoopPort for X11Desktop {
    fn add_poll(
        &mut self,
        _fd: i32,
        _events: FdEvents,
        _callback: FdCallback,
    ) -> FlameResult<FdHandle> {
        Err(unsupported("desktop host owns X11 event loop"))
    }
    fn remove_poll(&mut self, _handle: FdHandle) {}
    fn add_timer(
        &mut self,
        _delay_ms: u64,
        _callback: TimerCallback,
        _repeat: bool,
    ) -> FlameResult<TimerHandle> {
        Err(unsupported("desktop host owns timers"))
    }
    fn remove_timer(&mut self, _handle: TimerHandle) {}
    fn defer(&mut self, _callback: TimerCallback) -> FlameResult<TimerHandle> {
        Err(unsupported("desktop host owns deferred callbacks"))
    }
}
const BACKGROUND_UNSUPPORTED: &str = "X11 desktop adapter does not own wallpaper rendering";
const TRAY_UNSUPPORTED: &str = "X11 desktop adapter does not implement system tray ownership";

impl BackgroundPort for X11Desktop {
    fn project_background(&mut self, _state: &BackgroundState) -> FlameResult<()> {
        Err(unsupported(BACKGROUND_UNSUPPORTED))
    }
    fn reload_background(&mut self) -> FlameResult<()> {
        Err(unsupported(BACKGROUND_UNSUPPORTED))
    }
}
impl TrayPort for X11Desktop {
    fn set_tray_owner(&mut self, _output: &OutputId) -> FlameResult<()> {
        Err(unsupported(TRAY_UNSUPPORTED))
    }
    fn clear_tray_owner(&mut self) -> FlameResult<()> {
        Err(unsupported(TRAY_UNSUPPORTED))
    }
    fn tray_owner(&self) -> FlameResult<Option<OutputId>> {
        Err(unsupported(TRAY_UNSUPPORTED))
    }
}
impl WorkAreaPort for X11Desktop {
    fn base_work_areas(&self) -> FlameResult<Vec<(OutputId, Rect)>> {
        let work_area = self.root_work_area()?;
        let outputs = self.display_snapshot()?;
        Ok(shared::base_work_areas(work_area, &outputs.outputs))
    }
    fn apply_flame_reservations(&mut self, _reservations: &[(OutputId, Rect)]) -> FlameResult<()> {
        Err(unsupported(
            "X11 desktop adapter does not own work-area reservations",
        ))
    }
    fn request_recompute(&mut self) {}
}

/// Pure: `RandR` resources failed, so output geometry falls back to the root window.
pub(crate) fn randr_resource_fault(error: String) -> crate::wm::StartupFault {
    crate::wm::StartupFault {
        stage: "randr-resources",
        message: format!(
            "flamewm: RandR screen resources unavailable: {error}; blast radius: no per-output geometry/modes, falling back to root geometry"
        ),
        exit_code: None,
    }
}

/// Pure: values used when `RandR` resources are unavailable (no timestamp, no
/// outputs, no modes), so the single root-output fallback supplies geometry.
pub(crate) fn empty_randr_resources() -> (u32, Vec<u32>, Vec<randr::ModeInfo>) {
    (0, Vec::new(), Vec::new())
}

/// Pure: the reply of one per-output `RandR` query, or `None` after reporting it. A failed query
/// drops only that output (typically unplugged between the resource list and the query); the rest
/// of the snapshot is still built, and the hotplug event that follows re-runs the refresh.
pub(crate) fn output_reply_or_skip<T, E: std::fmt::Display>(
    output: u32,
    query: &str,
    reply: Result<T, E>,
) -> Option<T> {
    match reply {
        Ok(value) => Some(value),
        Err(error) => {
            eprintln!("flamewm: RandR {query} for output {output} failed, skipping it: {error}");
            None
        }
    }
}

impl X11Desktop {
    /// Outputs the user asked to change since the last call. The WM adopts them as the desktop
    /// baseline so a stale saved topology never overrides a user change made during a game.
    pub(crate) fn take_user_mode_outputs(&mut self) -> Vec<String> {
        std::mem::take(&mut self.user_mode_outputs)
    }
}

impl DisplayPort for X11Desktop {
    fn display_snapshot(&self) -> FlameResult<DisplaySnapshot> {
        // RandR is optional: without it the WM must still start. Blast radius: no
        // per-output modes or hotplug geometry; the existing root-output fallback below
        // supplies a single connected output so panels and geometry still work.
        let resources = self
            .conn
            .randr_get_screen_resources_current(self.root)
            .map_err(ReplyError::from)
            .and_then(x11rb::cookie::Cookie::reply);
        if let Err(error) = &resources {
            eprintln!("{}", randr_resource_fault(error.to_string()).message);
        }
        let (config_timestamp, output_ids, resource_modes) = resources.map_or_else(
            |_| empty_randr_resources(),
            |resources| {
                (
                    resources.config_timestamp,
                    resources.outputs,
                    resources.modes,
                )
            },
        );
        // Stable physical output identity: never infer primary from RandR
        // resource enumeration order (it can change after hotplug/rotation).
        // Send the primary query and every output query before awaiting any reply: the
        // per-output GetOutputInfo requests then share one round trip instead of one each.
        let primary_cookie = self.conn.randr_get_output_primary(self.root).ok();
        let output_total = output_ids.len();
        let output_cookies: Vec<_> = output_ids
            .iter()
            .filter_map(|&output| {
                let cookie = self
                    .conn
                    .randr_get_output_info(output, config_timestamp)
                    .map_err(ReplyError::from);
                output_reply_or_skip(output, "GetOutputInfo request", cookie)
                    .map(|cookie| (output, cookie))
            })
            .collect();
        // Outputs whose query failed; a snapshot where every query failed is an error (below).
        let mut failed = output_total - output_cookies.len();
        let primary_output = primary_cookie
            .and_then(|cookie| cookie.reply().ok())
            .map_or(0, |reply| reply.output);
        // A multi-output server can have connected but disabled CRTCs. Only a
        // genuinely single RandR output may use Xephyr's CRTC=0 fallback.
        let single_randr_output = output_total == 1;
        let mut outputs = Vec::with_capacity(output_total);
        for (output, cookie) in output_cookies {
            let info_reply = cookie.reply();
            let Some(info) = output_reply_or_skip(output, "GetOutputInfo", info_reply) else {
                failed += 1;
                continue;
            };
            // X lists any output scanning out from a CRTC as a monitor, even when the
            // driver cannot sense a sink (virtual heads, some docks). Follow that rule.
            if u8::from(info.connection) != u8::from(randr::Connection::CONNECTED) && info.crtc == 0
            {
                continue;
            }
            let modes = shared::display_modes(&info.modes, &resource_modes);
            let crtc = info.crtc;
            // A realised output scale presents the logical framebuffer, not the physical mode.
            let scale = crate::output_scale::applied_for(&String::from_utf8_lossy(&info.name));
            let (geometry, current_mode) = if crtc != 0 {
                let crtc_reply = self
                    .conn
                    .randr_get_crtc_info(crtc, config_timestamp)
                    .map_err(ReplyError::from)
                    .and_then(x11rb::cookie::Cookie::reply);
                let Some(c) = output_reply_or_skip(output, "GetCrtcInfo", crtc_reply) else {
                    failed += 1;
                    continue;
                };
                let (width, height) = scale.map_or((c.width, c.height), |(plan, _)| {
                    (plan.logical_width, plan.logical_height)
                });
                (
                    Rect::new(
                        i32::from(c.x),
                        i32::from(c.y),
                        i32::from(width),
                        i32::from(height),
                    ),
                    ModeId(u64::from(c.mode)),
                )
            } else {
                let root_size = self.root_size();
                // A lone Xephyr/legacy output can draw into the root even
                // when RandR has no matching mode. Keep its real geometry and
                // use mode 0 only to denote an unavailable mode switch.
                single_output_root_geometry(single_randr_output, root_size, &modes)
            };
            // Do not turn an attached-but-disabled RandR output into an
            // imaginary root-sized monitor. Its CRTC is zero and its geometry
            // is invalid; the UI may show it as disabled, but panel/workarea
            // ownership MUST NOT treat it as another active display. Xephyr's
            // single-output CRTC=0 compatibility is handled above only when
            // a reported mode exactly matches the real root resolution.
            // One lossy decode of the connector name shared by the id and the connector.
            let connector_name = String::from_utf8_lossy(&info.name).into_owned();
            outputs.push(OutputSnapshot {
                id: OutputId::new(connector_name.clone()),
                connector: connector_name,
                edid_identity: String::new(),
                connected: true,
                primary: output == primary_output,
                geometry,
                current_mode,
                modes,
                shell_scale_percent: scale.map_or(100, |(_, percent)| percent),

                rotation: flamewm_api::display::Rotation::Normal,
            });
        }
        // Every output query failed: the server is not answering RandR. Report it as an error so the
        // runtime re-arms the refresh, instead of publishing the root fallback as the real topology.
        if failed > 0 && failed == output_total {
            return Err(FlameError::io(
                "RandR output queries failed for every output",
            ));
        }
        if outputs.is_empty() {
            let root_size = self.root_size();
            if root_size.is_valid() {
                outputs.push(OutputSnapshot {
                    id: OutputId::new("default"),
                    connector: String::from("default"),
                    edid_identity: String::new(),
                    connected: true,
                    primary: true,
                    geometry: Rect::from_parts(Point::new(0, 0), root_size),
                    current_mode: ModeId(0),
                    modes: Vec::new(),
                    shell_scale_percent: 100,

                    rotation: flamewm_api::display::Rotation::Normal,
                });
            }
        }
        // Some nested and legacy X servers do not implement RandR primary.
        // In that case stabilize fallback by connector, not enumeration order.
        if !outputs
            .iter()
            .any(|output| output.primary && output.geometry.is_valid())
        {
            for output in &mut outputs {
                output.primary = false;
            }
            outputs.sort_by(|a, b| a.connector.cmp(&b.connector));
            if let Some(output) = outputs.iter_mut().find(|output| output.geometry.is_valid()) {
                output.primary = true;
            }
        }
        Ok(DisplaySnapshot {
            generation: u64::from(config_timestamp),
            outputs,
            pending: None,
        })
    }
    fn apply_mode(&mut self, output_name: &OutputId, mode: ModeId) -> FlameResult<TransactionId> {
        if self.pending_topology.is_some() {
            return Err(FlameError::new(
                ErrorCode::Busy,
                "display topology transaction pending",
            ));
        }
        // The platform service only calls this with no live transaction (it reverts a superseded one
        // first and retires before it reverts). A record left here by a refused rollback or an unplugged
        // output is stale and would make every later apply `Busy` until the WM restarts.
        self.pending_mode = None;
        let transaction = shared::apply_mode(
            &self.conn,
            self.root,
            &mut self.pending_mode,
            &mut self.next_transaction,
            output_name,
            mode,
        )?;
        // A user request: the WM adopts this output's new mode as the desktop, even during a game hold.
        self.user_mode_outputs.push(output_name.as_str().to_owned());
        Ok(transaction)
    }
    fn keep_mode(&mut self, transaction: TransactionId) -> FlameResult<()> {
        if self
            .pending_topology
            .as_ref()
            .is_some_and(|p| p.transaction == transaction)
        {
            self.pending_topology = None;
            return Ok(());
        }
        if self.pending_mode.map(|p| p.transaction) != Some(transaction) {
            return Err(FlameError::not_found("RandR mode transaction not found"));
        }
        self.pending_mode = None;
        Ok(())
    }
    fn revert_mode(&mut self, transaction: TransactionId) -> FlameResult<()> {
        if self
            .pending_topology
            .as_ref()
            .is_some_and(|p| p.transaction == transaction)
        {
            return self.revert_topology(transaction);
        }
        let pending = self
            .pending_mode
            .ok_or_else(|| FlameError::not_found("RandR mode transaction not found"))?;
        if pending.transaction != transaction {
            return Err(FlameError::not_found("RandR mode transaction not found"));
        }
        let resources = self
            .conn
            .randr_get_screen_resources_current(self.root)
            .map_err(FlameError::io)?
            .reply()
            .map_err(FlameError::io)?;
        let status = self
            .conn
            .randr_set_crtc_config(
                pending.crtc,
                CURRENT_TIME,
                resources.config_timestamp,
                pending.old_x,
                pending.old_y,
                pending.old_mode,
                pending.old_rotation,
                &[pending.output],
            )
            .map_err(FlameError::io)?
            .reply()
            .map_err(FlameError::io)?
            .status;
        if u8::from(status) != u8::from(randr::SetConfig::SUCCESS) {
            return Err(FlameError::new(
                ErrorCode::EngineRejected,
                "RandR rejected mode rollback",
            ));
        }
        self.pending_mode = None;
        self.flush()
    }

    fn apply_topology(
        &mut self,
        change: &flamewm_api::display::TopologyChange,
    ) -> FlameResult<TransactionId> {
        self.begin_topology(change)
    }
}

#[cfg(test)]
mod tests {
    use super::output_reply_or_skip;

    #[test]
    fn a_good_output_reply_passes_through_unchanged() {
        assert_eq!(
            output_reply_or_skip(7, "GetOutputInfo", Ok::<u8, &str>(3)),
            Some(3)
        );
    }

    #[test]
    fn a_failed_output_query_skips_only_that_output() {
        // A failed query is an absent output for this snapshot, not an error for the whole snapshot.
        assert_eq!(
            output_reply_or_skip(7, "GetCrtcInfo", Err::<u8, &str>("BadCrtc")),
            None
        );
    }
}
