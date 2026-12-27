//! XSETTINGS for `XWayland` clients, claimed by the compositor when nothing else owns `_XSETTINGS_S0`.
//!
//! GTK 3 and Qt xcb read `Gtk/CursorThemeName` and `Gtk/CursorThemeSize` from XSETTINGS before
//! their own settings, so an `XWayland` client follows the selected cursor theme and its live
//! changes. Only the two cursor keys are published. A foreign owner (a Plasma session, `xsettingsd`)
//! refuses the claim, and the compositor then runs without XSETTINGS.

use std::cell::RefCell;
use std::collections::BTreeMap;

use flamewm_xsettings::{
    ManagerOwnership, X11XSettingsManager, XSettingsValue, claim_x11_manager_on,
};
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::{Interest, LoopHandle, Mode, PostAction, RegistrationToken};

use crate::state::State;

thread_local! {
    /// The live claim. The compositor loop is the only thread that touches it.
    static CLAIM: RefCell<Option<Claim>> = const { RefCell::new(None) };
}

struct Claim {
    manager: X11XSettingsManager,
    /// Calloop source that drains the connection when the owner or a request arrives.
    source: Option<RegistrationToken>,
}

/// The cursor keys published on the `XWayland` display.
#[must_use]
pub fn cursor_settings(theme: &str, size: u32) -> BTreeMap<String, XSettingsValue> {
    BTreeMap::from([
        (
            "Gtk/CursorThemeName".to_owned(),
            XSettingsValue::Text(theme.to_owned()),
        ),
        (
            "Gtk/CursorThemeSize".to_owned(),
            XSettingsValue::Integer(i32::try_from(size).unwrap_or(24)),
        ),
    ])
}

/// Claims `_XSETTINGS_S0` on `XWayland` display `display` and publishes the cursor keys. A refused
/// claim is logged and leaves no claim behind. Any earlier claim (an `XWayland` restart) is released.
pub fn claim(handle: &LoopHandle<'static, State>, display: u32, theme: &str, size: u32) {
    release(handle);
    let name = format!(":{display}");
    let manager = match claim_x11_manager_on(&name, &cursor_settings(theme, size)) {
        Ok(manager) => manager,
        Err(error) => {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: XSettings not claimed on {name}: {error}"
            );
            return;
        }
    };
    let source = manager.port().stream_fd().ok().and_then(|fd| {
        handle
            .insert_source(
                Generic::new(fd, Interest::READ, Mode::Level),
                |_readiness, _fd, _state| Ok(on_readable()),
            )
            .ok()
    });
    CLAIM.with(|claim| *claim.borrow_mut() = Some(Claim { manager, source }));
}

/// Publishes the live cursor theme and size on the claimed display. A no-op without a claim, and
/// when the values are unchanged (the manager dedups the publish).
pub fn publish(theme: &str, size: u32) {
    CLAIM.with(|claim| {
        let mut slot = claim.borrow_mut();
        let Some(live) = slot.as_mut() else { return };
        if let Err(error) = live.manager.publish(&cursor_settings(theme, size)) {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: XSettings cursor publish failed: {error}"
            );
        }
    });
}

/// Calloop readiness: drain queued events. A lost selection or a broken connection drops the claim
/// and removes the source, so a dead socket never wakes the loop in a spin.
fn on_readable() -> PostAction {
    CLAIM.with(|claim| {
        let mut slot = claim.borrow_mut();
        let Some(live) = slot.as_mut() else {
            return PostAction::Remove;
        };
        let lost = match live.manager.drain_events() {
            Ok(_) => live.manager.ownership() != ManagerOwnership::Owned,
            Err(error) => {
                flamewm_api::diag_eprintln!("flamewm-wayland: XSettings connection lost: {error}");
                true
            }
        };
        if lost {
            *slot = None;
            PostAction::Remove
        } else {
            PostAction::Continue
        }
    })
}

/// Drops the current claim and its calloop source, if any.
fn release(handle: &LoopHandle<'static, State>) {
    let previous = CLAIM.with(|claim| claim.borrow_mut().take());
    if let Some(Claim {
        source: Some(token),
        ..
    }) = previous
    {
        handle.remove(token);
    }
}
