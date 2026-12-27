//! [`UiBackend`] over the X11 window loop.
//!
//! The display connection, reactor, geometry slot and press watch are X11 inputs, so they are
//! created here, per window, and never reach the app. The loop is the one the public
//! `run_*` entry points use: same registration order, same callbacks, same error propagation.

use flamewm_reactor::{Interest, Reactor};
use flamewm_render_x11::{RawPressWatch, SharedDisplay, WindowGeometrySlot, X11WindowIdentity};
use flamewm_ui_backend::{UiBackend, UiBackendKind, WakeSource, WindowConfig, WindowSession};

use crate::{
    UiWindowConfig, install_default_layout_measure,
    run_on_display_with_presses_and_reactor_geometry, wake_action,
};

/// The X11 backend. Stateless: each window opens its own connection, as the legacy entry points do.
#[derive(Clone, Copy, Debug, Default)]
pub struct X11Backend;

impl UiBackend for X11Backend {
    fn kind(&self) -> UiBackendKind {
        UiBackendKind::X11
    }

    fn run_window(&mut self, session: WindowSession<'_>) -> Result<(), String> {
        install_default_layout_measure();
        let WindowSession {
            document,
            config,
            role,
            wake,
            on_event,
            on_wake,
        } = session;
        let display = SharedDisplay::open()?;
        let mut reactor = Reactor::new().map_err(|error| error.to_string())?;
        // Level-triggered registrations. Each drain stays in the reactor until it retires, and the
        // reactor drops when this function returns, which ends them all. The tokens own nothing.
        for WakeSource { fd, mut drain } in wake {
            reactor
                .register_raw_fd_with_action(fd, Interest::READ, move |_, _| wake_action(drain()))
                .map_err(|error| error.to_string())?;
        }
        run_on_display_with_presses_and_reactor_geometry(
            display,
            document,
            x11_window_config(config),
            role,
            &mut reactor,
            WindowGeometrySlot::default(),
            RawPressWatch::default(),
            |_, _| Ok(()),
            |event, view| on_event(event, view),
            |view| on_wake(view),
        )
    }
}

fn x11_window_config(config: WindowConfig) -> UiWindowConfig {
    UiWindowConfig {
        width: config.width,
        height: config.height,
        x: config.x,
        y: config.y,
        title: config.title,
        identity: config.identity.map(|identity| X11WindowIdentity {
            instance: identity.instance,
            class: identity.class,
        }),
    }
}
