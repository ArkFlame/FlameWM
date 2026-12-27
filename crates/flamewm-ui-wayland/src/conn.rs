//! The connection and the calloop loop that drives the window.
//!
//! The loop has two halves. The calloop source only reads the socket, which wakes the loop. The
//! loop body then dispatches queued events, hands queued key presses to the owner, repaints if the
//! window is dirty, flushes requests, and blocks again. Event handling therefore never runs inside a
//! socket callback, and the owner's key callback never runs inside a protocol callback either.

use std::time::Instant;

use calloop::generic::Generic;
use calloop::{EventLoop, Interest, Mode, PostAction};
use wayland_client::Connection;
use wayland_client::globals::registry_queue_init;

use crate::window::Client;
use crate::{OutputPaintFn, OutputWindowOptions, WindowError, WindowSpec};

/// Connects, creates the window (or one per output), and dispatches events until the compositor
/// closes them or the key callback asks for the close.
pub(crate) fn run(
    spec: WindowSpec,
    paint: OutputPaintFn,
    options: OutputWindowOptions,
    per_output: bool,
) -> Result<(), WindowError> {
    let connection =
        Connection::connect_to_env().map_err(|error| WindowError::Connect(error.to_string()))?;
    let (globals, mut queue) = registry_queue_init::<Client>(&connection)
        .map_err(|error| WindowError::Connect(error.to_string()))?;
    let qh = queue.handle();
    let mut client = Client::new(&globals, &qh, spec, paint, options, per_output)?;

    let mut event_loop: EventLoop<Client> =
        EventLoop::try_new().map_err(|error| WindowError::Protocol(error.to_string()))?;
    let socket = Generic::new(connection.clone(), Interest::READ, Mode::Level);
    event_loop
        .handle()
        .insert_source(socket, |_, socket, client: &mut Client| {
            // A prepared read is cancelled by dropping its guard, so only a real read is kept.
            if let Some(guard) = socket.prepare_read()
                && let Err(error) = guard.read()
                && client.failure.is_none()
            {
                client.failure = Some(error.to_string());
            }
            Ok(PostAction::Continue)
        })
        .map_err(|error| WindowError::Protocol(error.error.to_string()))?;

    // Blocks until the socket is readable, or until a held key or the owner's timer is due.
    loop {
        queue
            .dispatch_pending(&mut client)
            .map_err(|error| WindowError::Protocol(error.to_string()))?;
        client.deliver_input();
        client.tick_timer(Instant::now());
        if let Some(message) = client.failure.take() {
            return Err(WindowError::Protocol(message));
        }
        client.repaint(&qh)?;
        if client.exit {
            return Ok(());
        }
        connection
            .flush()
            .map_err(|error| WindowError::Protocol(error.to_string()))?;
        event_loop
            .dispatch(client.wait_timeout(), &mut client)
            .map_err(|error| WindowError::Protocol(error.to_string()))?;
        client.fire_repeat();
    }
}
