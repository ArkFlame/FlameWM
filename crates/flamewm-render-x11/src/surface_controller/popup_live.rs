use super::*;
use crate::app::live_backdrop::{LIVE_INTERVAL, LiveFrame, LiveScene};
use crate::backdrop::LiveSurfaceFrame;
use std::time::Duration;

/// A popup owns its own scene, since the stack and sampled rectangle differ per window.
pub(super) struct PopupLive {
    pub(super) scene: LiveScene,
    refresh: Refresh,
}

struct Refresh {
    next_allowed: Instant,
    due: Option<Instant>,
}

impl Refresh {
    fn new(now: Instant) -> Self {
        Self {
            next_allowed: now + LIVE_INTERVAL,
            due: None,
        }
    }

    fn invalidate(&mut self, now: Instant) {
        // Keep the first deadline during a burst; damage cannot postpone a refresh.
        self.due.get_or_insert(now.max(self.next_allowed));
    }

    fn take_due(&mut self, now: Instant) -> bool {
        if self.due.is_some_and(|due| due <= now) {
            self.due = None;
            self.next_allowed = now + LIVE_INTERVAL;
            true
        } else {
            false
        }
    }
}

impl SurfaceController {
    pub(super) fn popup_live_backdrop(
        &mut self,
        id: SurfaceId,
        rect: (i32, i32, u32, u32),
        blur: u8,
    ) -> Result<Option<LiveSurfaceFrame>, String> {
        let window = self.instance_ref(id)?.app.window;
        let (display, screen) = (self.display, self.screen);
        if !self.popup_live.contains_key(&id) {
            // SAFETY: the controller owns a live display.
            let Some(scene) = (unsafe { LiveScene::new(display, screen) }) else {
                return Ok(None);
            };
            self.watch_root_changes();
            self.popup_live.insert(
                id,
                PopupLive {
                    scene,
                    refresh: Refresh::new(Instant::now()),
                },
            );
        }
        let popup = self.popup_live.get_mut(&id).expect("popup scene inserted");
        // SAFETY: the display and this surface's window are live.
        let frame = unsafe { popup.scene.compose(display, screen, window, rect, blur) };
        Ok(frame.map(|frame| match frame {
            LiveFrame::Unchanged => LiveSurfaceFrame::Unchanged,
            LiveFrame::Pixels(words) => LiveSurfaceFrame::Pixels(words),
        }))
    }

    pub(super) fn forget_popup_composition(&mut self, id: SurfaceId) {
        if let Some(popup) = self.popup_live.get_mut(&id) {
            popup.scene.forget_composed();
        }
    }

    pub(super) fn release_popup_live(&mut self, id: SurfaceId) {
        if let Some(mut popup) = self.popup_live.remove(&id)
            && !x_io_broken()
            && !x_error_seen()
            && display_fd_alive(self.display)
        {
            // SAFETY: the display is live. Restore the controller's root selection
            // after releasing a scene, which clears that selection.
            unsafe { popup.scene.release(self.display) };
            self.watch_root_changes();
        }
    }

    /// Route every event to each scene before normal surface dispatch. A damage
    /// notification belongs to one subscription even if scenes watch the same frame.
    pub(super) fn note_popup_live_event(&mut self, event: &XEvent) -> bool {
        if self.popup_live.is_empty() && !matches!(self.live_scene, Some(Some(_))) {
            return false;
        }
        let root = self.root_window();
        // A popup may have been sampled before its first map. Its position in
        // the root stack is only meaningful after MapNotify.
        let own_root_change = unsafe { event.xany.window == root }
            && is_inert_own_root_child_change(unsafe { event.type_ })
            && self.windows.contains_key(&unsafe { event.xmap.window });
        if own_root_change {
            if unsafe { event.type_ } == ROOT_CHILD_MAP_NOTIFY {
                let window = unsafe { event.xmap.window };
                let id = self.windows[&window];
                if let Some(Some(scene)) = self.live_scene.as_ref() {
                    scene.invalidate_stack();
                }
                if let Some(popup) = self.popup_live.get_mut(&id) {
                    popup.scene.invalidate_stack();
                    if self
                        .surfaces
                        .get(&id)
                        .is_some_and(|surface| surface.popup_backdrop.is_some())
                    {
                        popup.refresh.invalidate(Instant::now());
                    }
                }
            }
            return false;
        }
        let mut consumed = false;
        if let Some(Some(scene)) = self.live_scene.as_ref() {
            consumed |= scene.classify(event).0;
        }
        let now = Instant::now();
        for (id, popup) in &mut self.popup_live {
            let (handled, relevant) = popup.scene.classify(event);
            consumed |= handled;
            if relevant
                && self
                    .surfaces
                    .get(id)
                    .is_some_and(|surface| surface.popup_backdrop.is_some())
            {
                popup.refresh.invalidate(now);
            }
        }
        consumed && unsafe { event.xany.window != root }
    }

    pub(super) fn popup_live_timeout(&self, now: Instant) -> Option<Duration> {
        self.popup_live_deadline()
            .map(|due| due.saturating_duration_since(now))
    }

    /// Next event-driven popup refresh, or no deadline while idle.
    #[must_use]
    pub fn popup_live_deadline(&self) -> Option<Instant> {
        self.popup_live
            .values()
            .filter_map(|popup| popup.refresh.due)
            .min()
    }

    pub(super) fn invalidate_popup_geometry(&mut self, id: SurfaceId) {
        if self
            .surfaces
            .get(&id)
            .is_some_and(|surface| surface.popup_backdrop.is_some())
            && let Some(popup) = self.popup_live.get_mut(&id)
        {
            popup.refresh.invalidate(Instant::now());
        }
    }

    pub(super) fn refresh_due_popups(&mut self, now: Instant) -> Result<(), String> {
        let due: Vec<_> = self
            .popup_live
            .iter_mut()
            .filter_map(|(id, popup)| popup.refresh.take_due(now).then_some(*id))
            .collect();
        for id in due {
            let Some(instance) = self.surfaces.get(&id) else {
                self.release_popup_live(id);
                continue;
            };
            let Some((opacity, blur)) = instance.popup_backdrop else {
                self.release_popup_live(id);
                continue;
            };
            if !instance.shown && instance.overlay.is_some() {
                continue;
            }
            if !instance.shown || opacity >= 100 || instance.app.compositor_backdrop {
                self.release_popup_live(id);
                continue;
            }
            let rect = self.surface_device_rect(id)?;
            let (width, height) = (rect.width as u32, rect.height as u32);
            let mut words = match self.popup_live_backdrop(
                id,
                (rect.x as i32, rect.y as i32, width, height),
                blur,
            )? {
                Some(LiveSurfaceFrame::Pixels(words)) => words,
                Some(LiveSurfaceFrame::Unchanged) => continue,
                None => {
                    // The WM can withdraw its redirected-frame property. Never
                    // leave a previous window-inclusive snapshot on screen.
                    self.forget_popup_composition(id);
                    let Some(words) = self.desktop_backdrop(
                        (rect.x as i32, rect.y as i32, width, height),
                        opacity,
                        blur,
                    ) else {
                        self.set_surface_backdrop(id, None)?;
                        continue;
                    };
                    words
                }
            };
            let radius = backdrop_shape::popup_backdrop_radius_px(
                &self.instance_ref(id)?.document,
                width,
                height,
            );
            backdrop_shape::round_backdrop_words(&mut words, width, height, radius);
            // set_surface_backdrop avoids repainting when the uploaded pixels match.
            self.set_surface_backdrop(id, Some((&words, width, height)))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_has_no_deadline_and_bursts_coalesce_without_starvation() {
        let now = Instant::now();
        let mut refresh = Refresh::new(now);
        assert_eq!(refresh.due, None);
        refresh.invalidate(now);
        assert_eq!(refresh.due, Some(now + LIVE_INTERVAL));
        refresh.invalidate(now + LIVE_INTERVAL / 2);
        assert!(!refresh.take_due(now + LIVE_INTERVAL / 2));
        assert!(refresh.take_due(now + LIVE_INTERVAL));
        assert_eq!(refresh.due, None);
        assert!(!refresh.take_due(now + LIVE_INTERVAL * 10));
    }

    #[test]
    fn late_damage_is_immediate_and_following_refresh_is_throttled() {
        let now = Instant::now();
        let mut refresh = Refresh::new(now);
        let late = now + LIVE_INTERVAL * 3;
        refresh.invalidate(late);
        assert!(refresh.take_due(late));
        refresh.invalidate(late);
        assert_eq!(refresh.due, Some(late + LIVE_INTERVAL));
    }
}
