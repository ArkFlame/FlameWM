//! Repaints a window when a glyph's fallback face arrives after the frame that drew without it.
//!
//! `flamewm_render_core::glyphs` answers fallback lookups on a worker thread and calls every wake that
//! `add_fallback_wake` registered when an answer changes what paints. That wake writes one byte to a
//! socket pair. The reactor drains the byte and raises a flag, and the window loop marks its document
//! fully damaged on the same turn, so the frame repaints with the new face.

use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use flamewm_reactor::{FdAction, Interest, Reactor};
use flamewm_render_core::glyphs::add_fallback_wake;

/// The window side of the wake: set by the reactor when the worker has answered.
#[derive(Clone, Default)]
pub(crate) struct FallbackRepaint(Arc<AtomicBool>);

impl FallbackRepaint {
    /// Whether a fallback answer arrived since the last call. Clears the flag.
    pub(crate) fn take(&self) -> bool {
        self.0.swap(false, Ordering::AcqRel)
    }
}

/// Runs `run` with the fallback wake registered on `reactor`, then removes the registration.
///
/// The wake is process-wide and shared: every open window keeps its own registration, and the
/// guard removes it when this call returns. The writer stays alive for as long as this call runs,
/// so the reader never reports end-of-file (which would be readable forever and spin the loop)
/// while it is registered.
pub(crate) fn while_registered<T>(
    reactor: &mut Reactor,
    run: impl FnOnce(&mut Reactor, &FallbackRepaint) -> T,
) -> Result<T, String> {
    let (reader, writer) = UnixStream::pair().map_err(|error| error.to_string())?;
    reader
        .set_nonblocking(true)
        .and_then(|()| writer.set_nonblocking(true))
        .map_err(|error| error.to_string())?;
    let reader = Arc::new(reader);
    let writer = Arc::new(writer);
    let repaint = FallbackRepaint::default();
    let raised = Arc::clone(&repaint.0);
    let drain = Arc::clone(&reader);
    let token = reactor
        .register_raw_fd_with_action(reader.as_raw_fd(), Interest::READ, move |_, _| {
            let mut sink = [0_u8; 64];
            while matches!((&*drain).read(&mut sink), Ok(read) if read > 0) {}
            raised.store(true, Ordering::Release);
            FdAction::Continue
        })
        .map_err(|error| error.to_string())?;
    let sender = Arc::clone(&writer);
    // Nonblocking: a full socket already holds a pending wake, so a dropped byte changes nothing.
    // The guard keeps this window's wake registered alongside the other open windows'.
    let _wake = add_fallback_wake(move || {
        let _ = (&*sender).write(&[1]);
    });
    let result = run(reactor, &repaint);
    let _ = reactor.remove(token);
    Ok(result)
}
