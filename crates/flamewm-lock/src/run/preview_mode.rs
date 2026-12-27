//! Settings preview loop: shows the lock UI or the Ribbons screensaver without grabs or authentication.

use std::cell::Cell;
use std::rc::Rc;

use super::*;
use crate::preview;

/// The lock projection for a preview, built only for the non-Ribbons preview. Ribbons
/// shows no lock UI, so `project` is never called for it.
pub(super) fn preview_lock_ui<T>(ribbons: bool, project: impl FnOnce() -> T) -> Option<T> {
    (!ribbons).then(project)
}

/// Counts input wakes shared with the reactor callbacks. Rendering a Ribbons frame
/// does not call `due`, so frames never turn into pointer or keymask round trips.
#[derive(Clone)]
struct PreviewWake {
    count: Rc<Cell<usize>>,
    seen: usize,
}

impl PreviewWake {
    fn new() -> Self {
        Self {
            count: Rc::new(Cell::new(0)),
            seen: 0,
        }
    }

    fn counter(&self) -> Rc<Cell<usize>> {
        Rc::clone(&self.count)
    }

    /// `true` for a new input wake or for a safety check; both resample the input.
    fn due(&mut self, now: Instant, last_sample: Instant) -> bool {
        let count = self.count.get();
        let due =
            count != self.seen || now.saturating_duration_since(last_sample) >= PREVIEW_SAFETY;
        self.seen = count;
        due
    }
}

/// `WM_CLASS` of the settings preview window, distinct from the real lock windows.
fn preview_window_identity() -> X11WindowIdentity {
    X11WindowIdentity {
        instance: "flamewm-lock-preview".to_owned(),
        class: "flamewm-lock-preview".to_owned(),
    }
}

/// Shared preview loop. `ribbons` selects the animated background and nothing else.
pub(super) fn preview_loop(
    settings: &LockSettings,
    username: &str,
    ribbons: bool,
) -> Result<(), String> {
    // A preview entered from a reused library process must not render from
    // probes cached before a lock/unlock transition (the binary entrypoint is
    // a fresh process, so this is a no-op there). Preview takes no grab and
    // never authenticates, so this cannot affect the lock boundary.
    flamewm_session_core::invalidate_session_probes();
    let (root_width, root_height) = flamewm_ui_x11::root_geometry()?;
    let template = document::template()?;
    let mut runtime =
        SurfaceRuntime::new().map_err(|error| format!("create UI runtime: {error:?}"))?;
    let title = if ribbons {
        "FlameWM screensaver preview"
    } else {
        "FlameWM lock preview"
    };
    let surface = runtime
        .create_surface(
            template,
            overlay_config(root_width, root_height, title, preview_window_identity()),
        )
        .map_err(|error| format!("create preview surface: {error:?}"))?;
    // The document lays out in css pixels at the saved UI scale and rasterises at ui x device (issue #501).
    let ui = super::surface::lock_ui_scale();
    runtime
        .apply_output_scale(surface, ui)
        .map_err(|error| format!("scale preview surface: {error:?}"))?;
    let width = (root_width as f32 / ui).round().max(1.0) as u32;
    let height = (root_height as f32 / ui).round().max(1.0) as u32;
    let interval = crate::ribbons::frame_interval(u64::from(width) * u64::from(height));
    let started = Instant::now();
    let mut frames = ribbons.then(|| RibbonFrames::new(width, height, &settings.saver, started));
    // The first visible frame is a solid theme fill, exactly as the lock's
    // `create_lock_surface_cheap`: no image decode or cover-scale runs before the
    // preview is shown. The real background follows immediately after, as
    // `sync_live_settings` does for the lock. Ribbons has no cheap first frame, so
    // it keeps rendering its opening frame eagerly.
    let first_background = document::SharedBackground::from(match frames.as_mut() {
        Some(frames) => frames.frame(started),
        None => RuntimeImage {
            source: "lock-background-first-frame".to_string(),
            width,
            height,
            pixels: crate::background::flat(width, height, settings.background_color),
        },
    });
    let mut next_frame = started + interval;
    // Ribbons shows the background alone: its lock projection is never built.
    let lock_ui = preview_lock_ui(ribbons, || {
        (
            LockView::project(
                settings,
                local_now(),
                username,
                &PasswordBuffer::default(),
                Status::default(),
                false,
            ),
            PowerUi::new(SessionCapabilities::default()).view(),
        )
    });
    runtime
        .with_document(surface, |document_view| {
            document::apply_document(document_view, settings, width, height, &first_background)?;
            match &lock_ui {
                Some((view, power)) => {
                    document::apply_view(document_view, view)?;
                    document::apply_power(document_view, width, height, power)
                }
                None => document::set_lock_ui_shown(document_view, false),
            }
        })
        .map_err(|error| format!("theme preview surface: {error:?}"))?;
    show_raised(&mut runtime, surface, "preview")?;
    let mapped = Instant::now();
    // Same decode/cover-scale output as before, applied once to the already visible
    // surface through the existing background replace + redraw path.
    if !ribbons {
        let background = document::background_image(settings, width, height);
        runtime
            .with_document(surface, |document_view| {
                document::set_background(document_view, background)
            })
            .map_err(|error| format!("theme preview background: {error:?}"))?;
        runtime
            .redraw(surface)
            .map_err(|error| format!("redraw preview: {error:?}"))?;
    }

    let session = Rc::new(RefCell::new(Session::open()?));
    signals::install_preview_terminate();
    let mut reactor = Reactor::new().map_err(|error| format!("create reactor: {error}"))?;
    let mut wake = PreviewWake::new();
    let counter = wake.counter();
    let input_session = Rc::clone(&session);
    reactor
        .register_raw_fd_with_action(session.borrow().fd(), Interest::READ, move |_, _| {
            let drained = input_session.borrow_mut().drain_events();
            if drained.any {
                counter.set(counter.get() + 1);
            }
            FdAction::Continue
        })
        .map_err(|error| format!("watch preview input: {error}"))?;
    // Ribbons needs its own frame cadence; sampling input is not part of a frame.
    if ribbons {
        reactor
            .register_timer(interval, true, || {})
            .map_err(|error| format!("register preview frames: {error}"))?;
    }
    reactor
        .register_timer(PREVIEW_SAFETY, true, || {})
        .map_err(|error| format!("register preview safety net: {error}"))?;
    let sample = |session: &Session| {
        session
            .pointer()
            .map(|pointer| PreviewInput::new(pointer.x, pointer.y, pointer.mask, session.keymap()))
    };
    let mut previous = sample(&session.borrow());
    let mut last_sample = mapped;
    let event_counter = wake.counter();
    run_surface_runtime_with_reactor_access(
        &mut runtime,
        &mut reactor,
        move |_, _| {
            event_counter.set(event_counter.get() + 1);
            Ok(())
        },
        |runtime| {
            let now = Instant::now();
            if wake.due(now, last_sample) || signals::preview_terminate_requested() {
                last_sample = now;
                let current = sample(&session.borrow());
                let dismiss = signals::preview_terminate_requested()
                    || matches!((previous, current),
                        (Some(before), Some(now)) if preview::dismisses(mapped.elapsed(), &before, &now));
                if dismiss {
                    frames = None;
                    runtime
                        .destroy(surface)
                        .map_err(|error| UiBackendError::Renderer(format!("destroy preview: {error:?}")))?;
                }
                previous = current;
            }
            if let Some(frames) = frames.as_mut()
                && now >= next_frame
            {
                let (width, height) = frames.size();
                let pixels = frames.frame_shared(now);
                next_frame = now + interval;
                runtime
                    .with_document(surface, |view| {
                        document::set_background_shared(
                            view,
                            crate::ribbons::SOURCE,
                            width,
                            height,
                            pixels,
                        )
                    })
                    .map_err(|error| UiBackendError::Renderer(format!("update preview background: {error:?}")))?;
                runtime
                    .redraw(surface)
                    .map_err(|error| UiBackendError::Renderer(format!("redraw preview: {error:?}")))?;
            }
            Ok(())
        },
    )
    .map_err(|error| format!("preview loop: {error:?}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_wakes_are_counted_not_polled() {
        let mut wake = PreviewWake::new();
        let counter = wake.counter();
        let base = Instant::now();
        assert!(!wake.due(base, base));
        counter.set(counter.get() + 1);
        assert!(wake.due(base + Duration::from_millis(1), base));
        assert!(!wake.due(
            base + Duration::from_millis(2),
            base + Duration::from_millis(1)
        ));
        counter.set(counter.get() + 2);
        assert!(wake.due(
            base + Duration::from_millis(3),
            base + Duration::from_millis(2)
        ));
    }

    #[test]
    fn safety_check_resamples_even_without_input() {
        let mut wake = PreviewWake::new();
        let base = Instant::now();
        assert!(!wake.due(base + Duration::from_millis(1), base));
        assert!(wake.due(base + PREVIEW_SAFETY, base));
    }

    /// Frames must not be counted as input: a 33 ms Ribbons frame is not an X round trip.
    #[test]
    fn frame_time_does_not_count_as_a_wake() {
        let mut wake = PreviewWake::new();
        let start = Instant::now();
        assert!(!wake.due(start + FRAME_INTERVAL, start));
        assert_eq!(wake.count.get(), 0);
    }
}
