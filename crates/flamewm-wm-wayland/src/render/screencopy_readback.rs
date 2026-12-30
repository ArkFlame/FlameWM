//! Asynchronous half of screencopy. `serve_screencopy_frame` draws the scene offscreen and queues the
//! GPU copy; the pixels are mapped by a later paint once the fence has signalled, so the event loop
//! never waits for the GPU. Same pattern as `switcher_thumbs.rs` and `backdrop.rs` `ReducedReadback`.

use super::*;
use crate::screencopy::PendingCopy;
use smithay::backend::renderer::gles::GlesMapping;
use smithay::backend::renderer::sync::SyncPoint;

/// A readback whose fence has not signalled after this long fails its copies.
const READBACK_TIMEOUT: Duration = Duration::from_secs(1);

/// How often the fence is looked at while a readback is queued (as the backdrop fence poll).
const FENCE_POLL_INTERVAL: Duration = Duration::from_millis(8);

/// One readback queued on the GPU and the copies it answers.
pub(super) struct InFlight {
    pub(super) copies: Vec<PendingCopy>,
    pub(super) mapping: GlesMapping,
    pub(super) sync: SyncPoint,
    pub(super) issued: Instant,
    /// Capture instant, sent with `ready`: the pixels show the frame at issue, not at delivery.
    pub(super) stamp: (u32, u32, u32),
    pub(super) output: String,
    /// The output's capture size at issue; a resized or removed output fails the copies.
    pub(super) announced: Option<(u32, u32)>,
    pub(super) width: u32,
    pub(super) height: u32,
    /// `FLAMEWM_SCREENCOPY_DIAG` line prefix, completed with the pixel summary at delivery.
    pub(super) diag: Option<String>,
}

thread_local! {
    static IN_FLIGHT: RefCell<Vec<InFlight>> = const { RefCell::new(Vec::new()) };
    static POLL_ARMED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Queues `flight` and arms the fence poll, so it is delivered even on an idle desktop.
pub(super) fn push_in_flight(state: &State, flight: InFlight) {
    IN_FLIGHT.with_borrow_mut(|flights| flights.push(flight));
    arm_fence_poll(state);
}

/// Copies waiting on the GPU. They count against the paint queue bound.
pub(crate) fn screencopy_in_flight() -> usize {
    IN_FLIGHT.with_borrow(|flights| flights.iter().map(|flight| flight.copies.len()).sum())
}

/// Fails every queued readback: the session locked, or the renderer was replaced.
pub(crate) fn fail_screencopy_in_flight() {
    let flights = IN_FLIGHT
        .try_with(|slot| std::mem::take(&mut *slot.borrow_mut()))
        .unwrap_or_default();
    for flight in flights {
        crate::screencopy::fail(flight.copies);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    Wait,
    Deliver,
    Fail,
}

/// What to do with a queued readback. `stale` (locked session, changed output) wins over a
/// signalled fence: no such pixels reach a client.
const fn verdict(stale: bool, reached: bool, expired: bool) -> Verdict {
    match (stale, reached, expired) {
        (false, true, _) => Verdict::Deliver,
        (false, false, false) => Verdict::Wait,
        _ => Verdict::Fail,
    }
}

/// Maps and delivers every readback whose fence has signalled. Never waits for the GPU. Runs at the
/// start of a paint, where the renderer is.
pub fn collect_screencopy(state: &State, renderer: &mut GlowRenderer) {
    let flights = IN_FLIGHT.with_borrow_mut(std::mem::take);
    if flights.is_empty() {
        return;
    }
    let mut waiting = Vec::new();
    for mut flight in flights {
        // Dead frames are dropped first; a readback nobody wants is never mapped.
        flight.copies = crate::screencopy::live_copies(flight.copies);
        if flight.copies.is_empty() {
            continue;
        }
        let stale = state.session_locked
            || state.screencopy_capture_size(&flight.output) != flight.announced;
        let expired = flight.issued.elapsed() >= READBACK_TIMEOUT;
        match verdict(stale, flight.sync.is_reached(), expired) {
            Verdict::Wait => waiting.push(flight),
            Verdict::Fail => crate::screencopy::fail(flight.copies),
            Verdict::Deliver => deliver(renderer, flight),
        }
    }
    if !waiting.is_empty() {
        IN_FLIGHT.with_borrow_mut(|flights| flights.append(&mut waiting));
        arm_fence_poll(state);
    }
}

fn deliver(renderer: &mut GlowRenderer, flight: InFlight) {
    match renderer.map_texture(&flight.mapping) {
        Ok(rgba) => {
            if let Some(prefix) = &flight.diag {
                let (r, g, b, lit) = readback_summary(rgba);
                flamewm_api::diag_eprintln!("{prefix} mean_rgb={r},{g},{b} lit={lit:.4}");
            }
            crate::screencopy::serve(
                flight.copies,
                flight.width,
                flight.height,
                flight.stamp,
                rgba,
            );
        }
        Err(error) => {
            flamewm_api::diag_eprintln!("flamewm-wayland: screencopy readback failed: {error}");
            crate::screencopy::fail(flight.copies);
        }
    }
}

/// Arms one timer while readbacks are queued. It only asks for a paint (cursor-only, no scene
/// rebuild) once one can be mapped or has expired.
fn arm_fence_poll(state: &State) {
    if POLL_ARMED.replace(true) {
        return;
    }
    let armed = state.loop_handle.insert_source(
        smithay::reexports::calloop::timer::Timer::from_duration(FENCE_POLL_INTERVAL),
        |_, (), state: &mut State| {
            use smithay::reexports::calloop::timer::TimeoutAction;
            let (queued, actionable) = IN_FLIGHT.with_borrow(|flights| {
                let actionable = flights.iter().any(|flight| {
                    flight.sync.is_reached() || flight.issued.elapsed() >= READBACK_TIMEOUT
                });
                (!flights.is_empty(), actionable)
            });
            if queued && !actionable {
                return TimeoutAction::ToDuration(FENCE_POLL_INTERVAL);
            }
            POLL_ARMED.set(false);
            if actionable {
                state.request_cursor_paint();
            }
            TimeoutAction::Drop
        },
    );
    if armed.is_err() {
        POLL_ARMED.set(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_readback_is_never_delivered() {
        assert_eq!(verdict(true, true, false), Verdict::Fail);
        assert_eq!(verdict(false, true, true), Verdict::Deliver);
        assert_eq!(verdict(false, false, true), Verdict::Fail);
        assert_eq!(verdict(false, false, false), Verdict::Wait);
    }
}
