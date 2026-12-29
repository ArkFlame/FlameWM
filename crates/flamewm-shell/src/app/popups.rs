//! Quick-control and popup lifecycle: open/close, popup generation and anchor fallback.

use flamewm_shell::quick_controls::SupervisorError;

use super::*;

/// Delay before a refused CLOSE2 is resent: short enough that the popup closes unnoticed, and long
/// enough that a helper still draining a full pipe is not spun against.
const QUICK_CLOSE_RETRY: std::time::Duration = std::time::Duration::from_millis(50);

impl ShellLoop {
    /// C04: send quick-control CLOSE; close signals are owned in main
    /// (workspace change, menus, media open, outside release, geometry
    /// invalidation). Best-effort and nonfatal: the loop always survives.
    pub(crate) fn close_quick_control_nonfatal(&mut self) {
        let close = self.popup_session.active().and_then(|lease| {
            is_quick_popup_kind(&lease.kind).then_some(self.popup_session.close(lease.sequence))
        });
        let result = match close {
            Some(flamewm_shell_core::popup_session::PopupTransition::Close(lease)) => {
                let transition =
                    flamewm_shell_core::popup_session::PopupTransition::Close(lease.clone());
                let sequence = lease.sequence;
                let result = self.quick_control.close_session(sequence);
                // A helper that is not running has no popup left: release the lease too, or
                // `open` keeps answering `Keep` for this kind and the popup can never reopen.
                let helper_gone = result
                    .as_ref()
                    .err()
                    .is_some_and(|error| matches!(error, SupervisorError::NotRunning));
                if result.is_ok() || helper_gone {
                    self.popup_session.commit(&transition);
                }
                result
            }
            _ => self.quick_control.close(),
        };
        match result {
            // The lease and helper surface are gone only now. Keeping the
            // flags on error leaves the close path armed for a later retry.
            Ok(()) => {
                self.quick_close_retry_at = None;
                self.quick_audio_open = false;
                self.quick_kind_open = None;
            }
            Err(error) => match error {
                // NotRunning = no helper, nothing left to close: harmless, so the flags clear.
                SupervisorError::NotRunning => {
                    self.quick_close_retry_at = None;
                    self.quick_audio_open = false;
                    self.quick_kind_open = None;
                }
                // A full helper pipe refused the CLOSE2 and the lease is still held. Nothing else
                // sends that close, so the retry timer resends it until it lands.
                SupervisorError::WouldBlock => {
                    self.quick_close_retry_at = Some(std::time::Instant::now() + QUICK_CLOSE_RETRY);
                }
                other => {
                    flamewm_api::diag_eprintln!(
                        "flamewm-shell: quick-control close failed (nonfatal): {other}"
                    );
                }
            },
        }
    }

    /// Resends a refused CLOSE2 once its retry deadline has passed. Runs only while the lease is
    /// still held, so a close that already landed is never repeated.
    pub(super) fn tick_quick_close_retry(&mut self, now: std::time::Instant) {
        let Some(at) = self.quick_close_retry_at else {
            return;
        };
        if at > now {
            return;
        }
        self.quick_close_retry_at = None;
        let lease_held = self
            .popup_session
            .active()
            .is_some_and(|lease| is_quick_popup_kind(&lease.kind));
        if lease_held {
            self.close_quick_control_nonfatal();
        }
    }

    /// The quick-control host exited, so every quick popup it presented is gone. Releases the
    /// lease and the open flags that describe it. `open_quick_control` treats an active lease of
    /// the same kind as already open (`Keep`), so a stale lease makes the tray icon do nothing.
    pub(crate) fn release_quick_popup_after_host_exit(&mut self) {
        let sequence = self
            .popup_session
            .active()
            .filter(|lease| is_quick_popup_kind(&lease.kind))
            .map(|lease| lease.sequence);
        if let Some(sequence) = sequence {
            let transition = self.popup_session.close(sequence);
            self.popup_session.commit(&transition);
        }
        self.quick_audio_open = false;
        self.quick_kind_open = None;
    }

    /// J07: retained anchor + work area + edge -> supervisor.open, then
    /// return immediately. Failures are nonfatal (logged, loop survives).
    /// F10: always reads the current context generation first and
    /// refuses when edge/geometry is inconsistent.
    pub(crate) fn open_quick_control(
        &mut self,
        runtime: &mut SurfaceRuntime,
        name: &str,
        target: flamewm_shell_core::popup_session::PopupTarget,
    ) {
        use flamewm_shell::quick_controls::QuickControlKind;
        self.note_popup_generation("quick");
        if self.refuse_popup_on_inconsistent_geometry().is_some() {
            return;
        }
        let kind = match name {
            "volume" | "audio" => QuickControlKind::Audio,
            "network" => QuickControlKind::Network,
            "bluetooth" => QuickControlKind::Bluetooth,
            "clock" => QuickControlKind::Calendar,
            "battery" => QuickControlKind::Battery,
            "weather" => QuickControlKind::Weather,
            _ => return,
        };
        // Shell-owned and helper-owned popups share one active session.
        if self.surfaces.is_start_group_open()
            || self.surfaces.is_media_open()
            || self.surfaces.is_usage_open()
            || take_context_menu_for_popup(&mut self.context_menu)
        {
            if let Err(error) = self.close_transients(runtime) {
                flamewm_api::diag_eprintln!(
                    "flamewm-shell: close shell popup for quick popup failed: {error:?}"
                );
                return;
            }
        }
        let output = target.output.clone();
        let transition = self
            .popup_session
            .open(quick_popup_kind(kind), target.clone())
            .ok();
        let Some(transition) = transition else { return };
        let sequence = match &transition {
            flamewm_shell_core::popup_session::PopupTransition::Open(lease) => lease.sequence,
            flamewm_shell_core::popup_session::PopupTransition::Replace { next, .. } => {
                next.sequence
            }
            flamewm_shell_core::popup_session::PopupTransition::Keep => return,
            flamewm_shell_core::popup_session::PopupTransition::Close(_) => return,
        };
        let source_id = match kind {
            QuickControlKind::Network => "tray-network",
            QuickControlKind::Bluetooth => "tray-bluetooth",
            QuickControlKind::Audio => "tray-volume",
            QuickControlKind::Calendar => "clock-button",
            QuickControlKind::Battery => "tray-battery",
            QuickControlKind::Weather => "tray-weather",
        };
        // Retained anchor preferred; snapshot geometry is the sole
        // pre-map fallback (same contract as the in-process path).
        let Some(fallback) = self.pending_anchor_fallback(&output) else {
            return;
        };
        let Some(anchor) = self
            .surfaces
            .quick_anchor_for_output(runtime, &output, &fallback, source_id)
        else {
            return;
        };
        let Some(placement) = self.surfaces.placement_for_output(&output) else {
            return;
        };
        // Panel-aware work area: quick popups pin right to the output and fit
        // vertically inside it, so they never cover the panel strip.
        let work_area = placement.work_area;
        let panel_edge = placement.panel.edge;
        // The helper lays the popup out at the shared X scale, as the shell lays out its own surfaces.
        let scale_percent =
            crate::runtime::x_px_scale_percent(placement.output.shell_scale_percent);
        // Retained panel rect, logical like `work_area` and `anchor`: the helper clips slide
        // transit frames against the dock. `surface_device_rect` is X px and converts here.
        let dock = self
            .surfaces
            .panel_for_output(&output)
            .and_then(|panel| runtime.surface_device_rect(panel).ok())
            .map(|r| {
                crate::runtime::panel_native_logical_rect(flamewm_api::Rect::new(
                    r.x as i32,
                    r.y as i32,
                    r.width as i32,
                    r.height as i32,
                ))
            });
        if kind == QuickControlKind::Weather {
            // Fetch on this open; the feed goes out before OPEN on the same ordered channel.
            self.weather.request_open_fetch();
            self.push_weather_feed();
        }
        let sent = flamewm_shell::quick_controls::host::open_via_supervisor_scoped_nonfatal(
            &mut self.quick_control,
            flamewm_shell::quick_controls::protocol::OpenRequest {
                kind,
                anchor,
                work_area,
                panel_edge,
                dock,
                scope: None,
                scale_percent: Some(scale_percent),
            },
            flamewm_shell::quick_controls::protocol::OpenScope {
                output,
                topology_generation: target.topology_generation,
                sequence,
            },
        );
        if sent {
            self.popup_session.commit(&transition);
            self.quick_audio_open = kind == QuickControlKind::Audio;
            self.quick_kind_open = Some(kind);
            runtime.arm_raw_press_observer();
        }
    }

    /// Popup group that an outside-press dismissal would close right now.
    pub(crate) fn open_popup_group(&self) -> Option<&'static str> {
        if self.surfaces.is_start_group_open() {
            return Some("start");
        }
        if self.surfaces.is_media_open() {
            return Some("media");
        }
        if self.surfaces.is_usage_open() {
            return Some("usage");
        }
        self.quick_kind_open.map(quick_popup_group)
    }

    /// Pre-map anchor fallback: the panel snapshot geometry. Used only
    /// when no retained layout exists yet (same sole-fallback contract as
    /// the in-process popup path).
    pub(crate) fn pending_anchor_fallback(
        &self,
        output: &flamewm_api::OutputId,
    ) -> Option<flamewm_api::Rect> {
        self.surfaces.placement_for_output(output).map(|placement| {
            flamewm_shell::runtime::panel_native_logical_rect(placement.panel.geometry)
        })
    }

    /// F10: edge/geometry gate shared by every popup open path.
    pub(crate) fn refuse_popup_on_inconsistent_geometry(&self) -> Option<String> {
        match self.surfaces.check_edge_consistent() {
            Ok(()) => None,
            Err(diagnostic) => {
                debug_assert!(false, "{diagnostic}");
                flamewm_api::diag_eprintln!("flamewm-shell: popup open refused: {diagnostic}");
                Some(diagnostic)
            }
        }
    }

    /// F10: log-only note of the current context generation on popup
    /// opens. This read mutates and synchronizes nothing, and the
    /// throttled debug emission may be dropped entirely; callers must
    /// not rely on it for ordering or freshness. Correctness comes
    /// from `refuse_popup_on_inconsistent_geometry` and the fresh
    /// placement reads in each open path.
    pub(crate) fn note_popup_generation(&self, what: &'static str) {
        let (generation, revision) = self.surfaces.placement_generation();
        flamewm_debug::emit(
            flamewm_debug::DebugEventId("shell.popup.open.generation"),
            Duration::from_millis(500),
            || format!("F10 {what} generation={generation} revision={revision}"),
        );
    }

    /// Name of the currently open in-process status popup, if any.
    /// Helper-owned popups are never in-process, so only media qualifies.
    pub(crate) fn open_popup_name(&self) -> Option<&'static str> {
        if self.surfaces.is_media_open() {
            return Some("media");
        }
        if self.surfaces.is_usage_open() {
            return Some("usage");
        }
        None
    }
}

/// Whether a quick-control popup's taskbar item is still shown under `items`.
pub(super) fn quick_kind_shown(
    kind: flamewm_shell::quick_controls::QuickControlKind,
    items: flamewm_shell::projection::TaskbarItems,
) -> bool {
    use flamewm_shell::quick_controls::QuickControlKind;
    match kind {
        QuickControlKind::Audio => items.volume,
        QuickControlKind::Network => items.network,
        QuickControlKind::Bluetooth => items.bluetooth,
        QuickControlKind::Battery => items.battery,
        QuickControlKind::Weather => items.weather,
        QuickControlKind::Calendar => items.clock,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn quick_open_ack_commits_only_the_matching_lease_and_failures_release_it() {
        use flamewm_shell::quick_controls::protocol::OpenResult;
        use flamewm_shell_core::popup_session::{PopupKind, PopupSession, PopupTarget};
        let target = || PopupTarget {
            output: flamewm_api::OutputId::new("A"),
            topology_generation: 3,
            panels_revision: 6,
        };
        let mut presented = PopupSession::default();
        let open = presented.open(PopupKind::Audio, target()).unwrap();
        assert!(presented.commit(&open));
        let sequence = presented.active().unwrap().sequence;
        assert_eq!(
            super::apply_quick_open_result(&mut presented, OpenResult::Presented(sequence)),
            super::QuickOpenResolution::Presented,
        );
        assert_eq!(presented.active().unwrap().sequence, sequence);

        for failure in [
            OpenResult::Refused(sequence),
            OpenResult::RolledBack(sequence),
            OpenResult::HostExited(sequence),
        ] {
            let mut session = PopupSession::default();
            let open = session.open(PopupKind::Audio, target()).unwrap();
            assert!(session.commit(&open));
            assert_eq!(
                super::apply_quick_open_result(&mut session, failure),
                super::QuickOpenResolution::Failed,
            );
            assert!(session.active().is_none());
        }
    }

    #[test]
    fn stale_quick_open_result_cannot_clear_a_newer_popup_lease() {
        use flamewm_shell::quick_controls::protocol::OpenResult;
        use flamewm_shell_core::popup_session::{PopupKind, PopupSession, PopupTarget};
        let target = PopupTarget {
            output: flamewm_api::OutputId::new("A"),
            topology_generation: 3,
            panels_revision: 6,
        };
        let mut session = PopupSession::default();
        let old = session.open(PopupKind::Audio, target.clone()).unwrap();
        assert!(session.commit(&old));
        let old_sequence = session.active().unwrap().sequence;
        let next = session.open(PopupKind::Network, target).unwrap();
        assert!(session.commit(&next));
        let current = session.active().cloned().unwrap();
        assert_eq!(
            super::apply_quick_open_result(&mut session, OpenResult::Refused(old_sequence)),
            super::QuickOpenResolution::Stale,
        );
        assert_eq!(session.active(), Some(&current));
    }

    #[test]
    fn timed_out_quick_open_releases_lease_so_the_same_icon_reopens() {
        use flamewm_shell::quick_controls::protocol::OpenResult;
        use flamewm_shell_core::popup_session::{
            PopupKind, PopupSession, PopupTarget, PopupTransition,
        };
        let target = || PopupTarget {
            output: flamewm_api::OutputId::new("A"),
            topology_generation: 3,
            panels_revision: 6,
        };
        let mut session = PopupSession::default();
        let open = session.open(PopupKind::Audio, target()).unwrap();
        assert!(session.commit(&open));
        let sequence = session.active().unwrap().sequence;
        // The supervisor resolves an unanswered OPEN as HostExited once its ack deadline passes.
        assert_eq!(
            super::apply_quick_open_result(&mut session, OpenResult::HostExited(sequence)),
            super::QuickOpenResolution::Failed,
        );
        assert!(session.active().is_none());
        // Clicking the same icon again must open a popup, not answer Keep for a stale lease.
        let reopen = session.open(PopupKind::Audio, target()).unwrap();
        assert!(
            matches!(reopen, PopupTransition::Open(_)),
            "the same icon reopens after its lease is released"
        );
    }

    #[test]
    fn open_media_popup_closes_when_media_unavailable_or_idle() {
        use flamewm_api::system::{PlaybackState, ServiceAvailability, SystemSnapshot};
        let mut system = SystemSnapshot::default();
        system.media.availability = ServiceAvailability::Unavailable;
        system.media.playback = PlaybackState::Playing;
        assert!(
            super::media_popup_must_close(&system, true),
            "player gone must close the open media popup"
        );
        system.media.availability = ServiceAvailability::Available;
        system.media.playback = PlaybackState::Unavailable;
        assert!(
            super::media_popup_must_close(&system, true),
            "no playing/paused media must close the open media popup"
        );
        system.media.playback = PlaybackState::Playing;
        assert!(
            !super::media_popup_must_close(&system, true),
            "playing media keeps the popup open"
        );
        assert!(
            !super::media_popup_must_close(&system, false),
            "closed popup is never closed again"
        );
    }

    #[test]
    fn quick_popup_open_takes_and_closes_open_context_menu_only() {
        let mut context_menu = Some(flamewm_shell::ContextMenuState {
            kind: flamewm_shell::ContextMenuKind::Workspace { index: 0 },
            revision: 1,
            output: None,
            interaction: None,
            anchor: None,
        });
        assert!(super::take_context_menu_for_popup(&mut context_menu));
        assert!(context_menu.is_none(), "popup open releases the menu slot");
        assert!(
            !super::take_context_menu_for_popup(&mut context_menu),
            "no surface close is issued when no context menu is open"
        );
    }
}
