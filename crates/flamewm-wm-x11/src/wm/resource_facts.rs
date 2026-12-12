//! Authoritative resource facts from the WM's cached state. Reads only what the WM already holds:
//! no X round trip on the emit path. Observations not validated here stay `Fact::Unknown`.

use flamewm_api::resource_policy::{Fact, Rect as PolicyRect};
use flamewm_integrations_linux::process_identity::window_unit;

use crate::resource_emit::{AppFacts, OutputFacts, WmFacts, fact};
use crate::resource_snapshot::WindowView;

use super::*;

fn policy_rect(rect: crate::geometry::Rect) -> PolicyRect {
    PolicyRect {
        x: rect.x,
        y: rect.y,
        width: rect.width,
        height: rect.height,
    }
}

fn window_view(state: &ManagedClient, active: Option<Window>) -> WindowView {
    WindowView {
        mapped: fact(Some(state.frame_mapped)),
        // Visibility (minimise and workspace lag) is not validated yet.
        visible: Fact::Unknown,
        focused: fact(Some(active == Some(state.client))),
        fullscreen: fact(Some(state.is_fullscreen())),
        maximized: fact(Some(state.is_maximized())),
        // Borderless-detached needs a validated scanout check; never guessed.
        borderless_detached: Fact::Unknown,
        bounds: Some(policy_rect(state.outer)),
    }
}

impl<C: Connection> Wm<'_, C> {
    /// Snapshot of the cached WM state for one resource emit. No X round trip.
    pub(crate) fn resource_facts(&self) -> WmFacts {
        let active = self.active;
        // Sorted by client window so change detection never sees hash-map order.
        let mut clients: Vec<&ManagedClient> = self.clients.values().collect();
        clients.sort_unstable_by_key(|state| state.client);
        let apps = clients
            .into_iter()
            .map(|state| {
                let pid = self.xres.pid_for(state.client);
                AppFacts {
                    // Only a validated, nonzero XRes PID may name a launcher scope. The XWayland
                    // server is never launched into one, so it cannot resolve to a unit.
                    unit: pid
                        .filter(|entry| entry.local_owner_validated && entry.pid != 0)
                        .and_then(|entry| i32::try_from(entry.pid).ok())
                        .and_then(window_unit),
                    app_id: state.wm_class.to_string(),
                    fullscreen_opt_out: true,
                    pid,
                    windows: vec![window_view(state, active)],
                }
            })
            .collect();
        let outputs = (!self.output_work_areas.is_empty()).then(|| {
            self.output_work_areas
                .iter()
                .map(|area| OutputFacts {
                    id: area.output.0.clone(),
                    // A work area exists only for an output the WM currently drives.
                    powered: Fact::Yes,
                    bounds: Some(policy_rect(area.geometry)),
                })
                .collect()
        });
        WmFacts {
            enabled: true,
            seat_active: Fact::Unknown,
            // Cached from the root PropertyNotify; `Unknown` until the first observation.
            locked: fact(self.session_locked),
            outputs,
            apps,
        }
    }
}
