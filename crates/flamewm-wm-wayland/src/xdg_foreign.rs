//! `xdg-foreign-unstable-v2` (`zxdg_exporter_v2` / `zxdg_importer_v2`): a client exports one of its
//! toplevels as an opaque handle, and another client imports that handle to make its own toplevel a
//! child of it. Portal dialogs and cross-process transients depend on this.
//!
//! Smithay implements the requests and the handle bookkeeping. This module owns only the handler
//! hook and the delegation; the state object is created in `CompatState::new`, next to the
//! xdg-activation global it mirrors. Both globals are advertised to every client, as smithay creates
//! them without a visibility filter. The privileged-interface list does not name them.

use smithay::delegate_xdg_foreign;
use smithay::wayland::xdg_foreign::{XdgForeignHandler, XdgForeignState};

use crate::state::State;

impl XdgForeignHandler for State {
    fn xdg_foreign_state(&mut self) -> &mut XdgForeignState {
        &mut self.compat.xdg_foreign
    }
}

delegate_xdg_foreign!(State);
