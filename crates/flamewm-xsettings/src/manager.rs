//! `XSettings` manager ownership and publication over an abstract X11 port.
//!
//! [`acquire_manager`] implements the claim sequence: refuse a foreign owner,
//! create a manager window, obtain a server timestamp, take the selection,
//! verify ownership, announce with a `MANAGER` client message on the root, and
//! publish the first settings blob. All protocol side effects go through
//! [`ManagerPort`]; the X11 adapter lives in `x11.rs`.

use std::collections::BTreeMap;
use std::os::fd::RawFd;

use flamewm_api::{FlameError, FlameResult};

use crate::blob::{PublishedState, encode_blob, next_publication};
use crate::{XSETTINGS_SELECTION, XSettingsInput, XSettingsValue, published_settings};

pub const MANAGER_MESSAGE_ATOM: &str = "MANAGER";
pub const SETTINGS_PROPERTY_ATOM: &str = "_XSETTINGS_SETTINGS";

/// A `SelectionClear` observed on the manager connection. `window` is the
/// window that lost the selection (the manager window when we are the owner).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectionClear {
    pub window: u32,
    pub selection: String,
}

/// Whether `FlameWM` still owns `_XSETTINGS_S0`. `Lost` is terminal for the
/// process: `FlameWM` never reclaims the selection from a new owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManagerOwnership {
    Owned,
    Lost,
}

/// Pure ownership transition. Only a clear of [`XSETTINGS_SELECTION`] on
/// `owned_window` while `Owned` moves to `Lost`. Returns the next state and
/// whether this call caused the transition (so the loss is logged once).
#[must_use]
pub fn ownership_after_clear(
    current: ManagerOwnership,
    owned_window: u32,
    clear: &SelectionClear,
) -> (ManagerOwnership, bool) {
    if current == ManagerOwnership::Owned
        && clear.window == owned_window
        && clear.selection == XSETTINGS_SELECTION
    {
        (ManagerOwnership::Lost, true)
    } else {
        (current, false)
    }
}

/// Raw X11 side effects needed to own `_XSETTINGS_S0`. Window and atom ids are
/// opaque `u32` values; `0` means "no owner" in [`ManagerPort::selection_owner`].
pub trait ManagerPort {
    /// Current selection owner window, or `0` when unowned.
    fn selection_owner(&mut self, selection: &str) -> FlameResult<u32>;
    /// Create the (unmapped) manager window that will own the selection.
    fn create_manager_window(&mut self) -> FlameResult<u32>;
    /// Destroy a window made by [`Self::create_manager_window`]. Destroying the owner
    /// window also releases any selection it still holds.
    fn destroy_manager_window(&mut self, window: u32) -> FlameResult<()>;
    /// Obtain a real server timestamp by generating a property change on `window`.
    fn acquire_timestamp(&mut self, window: u32) -> FlameResult<u32>;
    /// Take ownership of `selection` for `window` at `timestamp`.
    fn set_selection_owner(
        &mut self,
        selection: &str,
        window: u32,
        timestamp: u32,
    ) -> FlameResult<()>;
    /// Send the `XSettings` `MANAGER` client message to the root window.
    fn announce_manager(&mut self, timestamp: u32, selection: &str, window: u32)
    -> FlameResult<()>;
    /// Replace the `_XSETTINGS_SETTINGS` property on the manager window.
    fn write_settings(&mut self, window: u32, blob: &[u8]) -> FlameResult<()>;
    /// Return the next pending `SelectionClear` on the manager connection, or
    /// `None` when the queue is empty. Must not block. Other events are consumed.
    fn next_selection_clear(&mut self) -> FlameResult<Option<SelectionClear>>;
    /// Descriptor of the manager connection. The reactor watches it for read
    /// readiness so a `SelectionClear` is observed without any timer or poll.
    /// `None` only for ports with no pollable descriptor.
    fn wake_fd(&self) -> Option<RawFd>;
}

/// A live `XSettings` manager: owns the selection through its port and tracks the
/// published state so later publications compute serials correctly.
#[derive(Debug)]
pub struct XSettingsManager<P: ManagerPort> {
    port: P,
    window: u32,
    state: PublishedState,
    ownership: ManagerOwnership,
    /// Last input accepted by `republish`. An identical input maps to the same
    /// settings table, so repeating it can skip the whole table rebuild.
    last_input: Option<XSettingsInput>,
}

impl<P: ManagerPort> XSettingsManager<P> {
    /// Manager window that owns `_XSETTINGS_S0`.
    #[must_use]
    pub fn window(&self) -> u32 {
        self.window
    }

    /// Currently published state (serial and per-setting change serials).
    #[must_use]
    pub fn state(&self) -> &PublishedState {
        &self.state
    }

    /// Borrow the port, e.g. to inspect a fake in tests.
    #[must_use]
    pub fn port(&self) -> &P {
        &self.port
    }

    /// Current ownership of `_XSETTINGS_S0` as last observed by [`Self::drain_events`].
    #[must_use]
    pub fn ownership(&self) -> ManagerOwnership {
        self.ownership
    }

    /// Descriptor the reactor must watch (read readiness) to observe
    /// `SelectionClear` on the manager connection. Registration is owned by the
    /// reactor; this type never polls.
    #[must_use]
    pub fn wake_fd(&self) -> Option<RawFd> {
        self.port.wake_fd()
    }

    /// Reactor entry point, called when [`Self::wake_fd`] is readable. Drains
    /// the manager connection and returns `true` when this call lost the
    /// selection. Publishes nothing.
    pub fn on_manager_readable(&mut self) -> FlameResult<bool> {
        self.drain_events()
    }

    /// Consume pending manager-connection events. A `SelectionClear` for our
    /// window and selection moves `Owned -> Lost` and is logged once; `FlameWM`
    /// does not fight the new owner. Returns `true` when this call lost ownership.
    pub fn drain_events(&mut self) -> FlameResult<bool> {
        let mut lost_now = false;
        while let Some(clear) = self.port.next_selection_clear()? {
            let (next, transitioned) = ownership_after_clear(self.ownership, self.window, &clear);
            self.ownership = next;
            if transitioned {
                lost_now = true;
                eprintln!(
                    "flamewm: lost _XSETTINGS_S0 selection to another manager; XSettings no longer published"
                );
            }
        }
        Ok(lost_now)
    }

    /// Publish `desired` if it differs from the current settings. Pending
    /// events are drained first, so a `SelectionClear` already queued on the
    /// connection stops publication even when no reactor wake has run yet.
    /// Returns `true` when a new serial was written, `false` for a no-op or when
    /// the manager has lost the selection (a lost manager never writes).
    pub fn publish(&mut self, desired: &BTreeMap<String, XSettingsValue>) -> FlameResult<bool> {
        // A direct table publish invalidates any input-level dedup: the caller owns the table.
        self.last_input = None;
        self.publish_desired(desired)
    }

    fn publish_desired(&mut self, desired: &BTreeMap<String, XSettingsValue>) -> FlameResult<bool> {
        self.drain_events()?;
        if self.ownership != ManagerOwnership::Owned {
            return Ok(false);
        }
        let Some(next) = next_publication(&self.state, desired) else {
            return Ok(false);
        };
        let blob = encode_blob(&next)?;
        self.port.write_settings(self.window, &blob)?;
        self.state = next;
        // `write_settings` waits for the server's reply, and events that arrive during
        // that wait are queued inside the connection. The socket will not become
        // readable again for them, so the reactor would never wake: drain them now.
        self.drain_events()?;
        Ok(true)
    }

    /// Typed republish entry point for the WM settings-change path: publishes
    /// [`published_settings`] for `input` (only on change). An input equal to the
    /// last accepted one skips rebuilding and diffing the table; the manager
    /// connection is still drained so a `SelectionClear` is never missed.
    pub fn republish(&mut self, input: &XSettingsInput) -> FlameResult<bool> {
        if self.last_input.as_ref() == Some(input) {
            return self.drain_events().map(|_| false);
        }
        let desired = published_settings(input);
        let published = self.publish_desired(&desired)?;
        if self.ownership == ManagerOwnership::Owned {
            // `Ok(false)` here means the table already matched the published state,
            // so this input is now the one that describes the current state.
            self.last_input = Some(input.clone());
        }
        Ok(published)
    }
}

/// Claim `_XSETTINGS_S0` and publish `desired`.
///
/// Refuses when an owner is visible at the first check and never replaces a visible owner.
/// The check and the claim are separate X11 requests, so another client can take the selection
/// between them; the ownership check after the claim refuses that case. Every failure after the
/// manager window exists destroys that window, which also releases a selection it already holds.
pub fn acquire_manager<P: ManagerPort>(
    mut port: P,
    selection: &str,
    desired: &BTreeMap<String, XSettingsValue>,
) -> FlameResult<XSettingsManager<P>> {
    if port.selection_owner(selection)? != 0 {
        return Err(FlameError::unavailable(
            "XSettings manager already owned; refusing to replace existing owner",
        ));
    }
    let window = port.create_manager_window()?;
    if let Err(error) = claim_selection(&mut port, selection, window) {
        discard_manager_window(&mut port, window);
        return Err(error);
    }
    let mut manager = XSettingsManager {
        port,
        window,
        state: PublishedState::default(),
        ownership: ManagerOwnership::Owned,
        last_input: None,
    };
    if let Err(error) = manager.publish(desired) {
        discard_manager_window(&mut manager.port, window);
        return Err(error);
    }
    Ok(manager)
}

/// Take the selection for `window` and announce it. Fails when the server does not
/// grant ownership to `window`.
fn claim_selection<P: ManagerPort>(port: &mut P, selection: &str, window: u32) -> FlameResult<()> {
    let timestamp = port.acquire_timestamp(window)?;
    port.set_selection_owner(selection, window, timestamp)?;
    if port.selection_owner(selection)? != window {
        return Err(FlameError::unavailable(
            "XSettings selection ownership was not granted to FlameWM",
        ));
    }
    port.announce_manager(timestamp, selection, window)
}

/// Destroy the manager window on a failed acquire. The acquire error is the one the caller
/// needs, so a failed destroy is dropped here.
fn discard_manager_window<P: ManagerPort>(port: &mut P, window: u32) {
    let _ = port.destroy_manager_window(window);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::XSETTINGS_SELECTION;
    use std::cell::RefCell;
    use std::rc::Rc;

    use flamewm_api::ErrorCode;

    const FOREIGN_OWNER: u32 = 0x0900_0001;
    const WINDOW: u32 = 0x0400_0002;
    const TIMESTAMP: u32 = 4242;
    const WAKE_FD: RawFd = 7;

    #[derive(Debug, Clone, PartialEq, Eq)]
    enum Call {
        SetOwner { window: u32, timestamp: u32 },
        Announce { timestamp: u32, window: u32 },
        Write { window: u32, len: usize },
    }

    #[derive(Debug, Default)]
    struct FakePort {
        owner: u32,
        set_owner_grants: bool,
        /// A rival client takes the selection right after our claim.
        rival_after_set: bool,
        calls: Vec<Call>,
        pending_clears: Vec<SelectionClear>,
        /// Simulates a `SelectionClear` the server sends while `write_settings` waits for its reply.
        clear_during_write: Option<SelectionClear>,
        /// Windows passed to `destroy_manager_window`, shared so a test can read them after the port moves.
        destroyed: Rc<RefCell<Vec<u32>>>,
    }

    impl FakePort {
        fn free() -> Self {
            Self {
                owner: 0,
                set_owner_grants: true,
                ..Default::default()
            }
        }
    }

    fn clear(window: u32, selection: &str) -> SelectionClear {
        SelectionClear {
            window,
            selection: selection.to_owned(),
        }
    }

    impl ManagerPort for FakePort {
        fn selection_owner(&mut self, selection: &str) -> FlameResult<u32> {
            assert_eq!(selection, XSETTINGS_SELECTION);
            let claimed = self
                .calls
                .iter()
                .any(|call| matches!(call, Call::SetOwner { .. }));
            if self.rival_after_set && claimed {
                return Ok(FOREIGN_OWNER);
            }
            Ok(self.owner)
        }
        fn create_manager_window(&mut self) -> FlameResult<u32> {
            Ok(WINDOW)
        }
        fn destroy_manager_window(&mut self, window: u32) -> FlameResult<()> {
            self.destroyed.borrow_mut().push(window);
            Ok(())
        }
        fn acquire_timestamp(&mut self, window: u32) -> FlameResult<u32> {
            assert_eq!(window, WINDOW);
            Ok(TIMESTAMP)
        }
        fn set_selection_owner(
            &mut self,
            _selection: &str,
            window: u32,
            timestamp: u32,
        ) -> FlameResult<()> {
            self.calls.push(Call::SetOwner { window, timestamp });
            if self.set_owner_grants {
                self.owner = window;
            }
            Ok(())
        }
        fn announce_manager(
            &mut self,
            timestamp: u32,
            selection: &str,
            window: u32,
        ) -> FlameResult<()> {
            assert_eq!(selection, XSETTINGS_SELECTION);
            self.calls.push(Call::Announce { timestamp, window });
            Ok(())
        }
        fn write_settings(&mut self, window: u32, blob: &[u8]) -> FlameResult<()> {
            self.calls.push(Call::Write {
                window,
                len: blob.len(),
            });
            if let Some(clear) = self.clear_during_write.take() {
                self.pending_clears.push(clear);
            }
            Ok(())
        }
        fn next_selection_clear(&mut self) -> FlameResult<Option<SelectionClear>> {
            if self.pending_clears.is_empty() {
                Ok(None)
            } else {
                Ok(Some(self.pending_clears.remove(0)))
            }
        }
        fn wake_fd(&self) -> Option<RawFd> {
            Some(WAKE_FD)
        }
    }

    fn settings() -> BTreeMap<String, XSettingsValue> {
        BTreeMap::from([("Xft/Antialias".to_owned(), XSettingsValue::Integer(1))])
    }

    #[test]
    fn claims_free_selection_then_announces_and_publishes() {
        let manager = acquire_manager(FakePort::free(), XSETTINGS_SELECTION, &settings())
            .expect("free selection is claimed");
        assert_eq!(manager.window(), WINDOW);
        assert_eq!(manager.state().serial, 1);
        assert_eq!(
            manager.port().calls,
            vec![
                Call::SetOwner {
                    window: WINDOW,
                    timestamp: TIMESTAMP,
                },
                Call::Announce {
                    timestamp: TIMESTAMP,
                    window: WINDOW,
                },
                Call::Write {
                    window: WINDOW,
                    len: manager_blob_len(),
                },
            ]
        );
    }

    fn manager_blob_len() -> usize {
        // header(12) + name entry: 4 + 16 padded name, serial 4, value 4
        // "Xft/Antialias" is 13 bytes -> padded 16.
        12 + 4 + 16 + 4 + 4
    }

    #[test]
    fn refuses_foreign_owner_without_side_effects() {
        let port = FakePort {
            owner: FOREIGN_OWNER,
            set_owner_grants: true,
            ..Default::default()
        };
        let error = acquire_manager(port, XSETTINGS_SELECTION, &settings())
            .expect_err("foreign owner must be respected");
        assert_eq!(error.code, ErrorCode::Unavailable);
    }

    #[test]
    fn fails_when_server_does_not_grant_selection() {
        let port = FakePort {
            owner: 0,
            set_owner_grants: false,
            ..Default::default()
        };
        let error = acquire_manager(port, XSETTINGS_SELECTION, &settings())
            .expect_err("lost ownership race must fail");
        assert_eq!(error.code, ErrorCode::Unavailable);
    }

    #[test]
    fn rival_claim_after_our_set_destroys_our_window() {
        let destroyed = Rc::new(RefCell::new(Vec::new()));
        let port = FakePort {
            set_owner_grants: true,
            rival_after_set: true,
            destroyed: Rc::clone(&destroyed),
            ..Default::default()
        };
        let error = acquire_manager(port, XSETTINGS_SELECTION, &settings())
            .expect_err("rival owner must be detected after our claim");
        assert_eq!(error.code, ErrorCode::Unavailable);
        assert_eq!(*destroyed.borrow(), vec![WINDOW]);
    }

    #[test]
    fn successful_claim_keeps_the_manager_window() {
        let destroyed = Rc::new(RefCell::new(Vec::new()));
        let port = FakePort {
            destroyed: Rc::clone(&destroyed),
            ..FakePort::free()
        };
        let manager = acquire_manager(port, XSETTINGS_SELECTION, &settings())
            .expect("free selection is claimed");
        assert_eq!(manager.window(), WINDOW);
        assert!(destroyed.borrow().is_empty());
    }

    #[test]
    fn publish_writes_only_on_change_and_bumps_serial() {
        let mut manager =
            acquire_manager(FakePort::free(), XSETTINGS_SELECTION, &settings()).expect("claim");
        assert!(!manager.publish(&settings()).expect("no-op"));
        assert_eq!(manager.port().calls.len(), 3);
        let changed = BTreeMap::from([("Xft/Antialias".to_owned(), XSettingsValue::Integer(0))]);
        assert!(manager.publish(&changed).expect("change"));
        assert_eq!(manager.state().serial, 2);
        assert_eq!(manager.port().calls.len(), 4);
        assert!(matches!(
            manager.port().calls.last(),
            Some(Call::Write { window: WINDOW, .. })
        ));
    }

    #[test]
    fn republish_is_a_no_op_for_an_unchanged_input() {
        let mut manager = claimed();
        let input = XSettingsInput::default();
        assert!(
            !manager.republish(&input).expect("state starts at default"),
            "default input already matches the published table"
        );
        let serial = manager.state().serial;
        let calls = manager.port().calls.len();
        assert!(!manager.republish(&input).expect("repeat is a no-op"));
        assert_eq!(manager.state().serial, serial);
        assert_eq!(manager.port().calls.len(), calls);

        let changed = light_input();
        assert!(
            manager
                .republish(&changed)
                .expect("changed input publishes")
        );
        assert_eq!(manager.state().serial, serial + 1);
        assert!(
            !manager
                .republish(&changed)
                .expect("changed input is now current")
        );
    }

    fn claimed() -> XSettingsManager<FakePort> {
        acquire_manager(
            FakePort::free(),
            XSETTINGS_SELECTION,
            &published_settings(&XSettingsInput::default()),
        )
        .expect("claim")
    }

    fn light_input() -> XSettingsInput {
        XSettingsInput {
            appearance: flamewm_api::settings::AppearanceMode::Light,
            ..XSettingsInput::default()
        }
    }

    #[test]
    fn selection_clear_for_manager_selection_flips_owned_to_lost_once() {
        assert_eq!(
            ownership_after_clear(
                ManagerOwnership::Owned,
                WINDOW,
                &clear(WINDOW, XSETTINGS_SELECTION)
            ),
            (ManagerOwnership::Lost, true)
        );
        let mut manager = claimed();
        assert_eq!(manager.ownership(), ManagerOwnership::Owned);
        manager
            .port
            .pending_clears
            .push(clear(WINDOW, XSETTINGS_SELECTION));
        assert!(manager.drain_events().expect("drain"));
        assert_eq!(manager.ownership(), ManagerOwnership::Lost);
        manager
            .port
            .pending_clears
            .push(clear(WINDOW, XSETTINGS_SELECTION));
        assert!(!manager.drain_events().expect("second drain"));
        assert_eq!(manager.ownership(), ManagerOwnership::Lost);
    }

    #[test]
    fn unrelated_selection_clear_is_ignored() {
        let mut manager = claimed();
        manager
            .port
            .pending_clears
            .push(clear(WINDOW, "_NET_WM_S0"));
        manager
            .port
            .pending_clears
            .push(clear(0x0400_0099, XSETTINGS_SELECTION));
        assert!(!manager.drain_events().expect("drain"));
        assert_eq!(manager.ownership(), ManagerOwnership::Owned);
        assert_eq!(
            ownership_after_clear(
                ManagerOwnership::Owned,
                WINDOW,
                &clear(WINDOW, "_NET_WM_S0")
            ),
            (ManagerOwnership::Owned, false)
        );
    }

    #[test]
    fn republish_identical_input_writes_nothing() {
        let mut manager = claimed();
        let calls_before = manager.port().calls.len();
        assert!(
            !manager
                .republish(&XSettingsInput::default())
                .expect("republish")
        );
        assert_eq!(manager.port().calls.len(), calls_before);
        assert_eq!(manager.state().serial, 1);
    }

    #[test]
    fn republish_changed_value_bumps_serial_and_writes() {
        let mut manager = claimed();
        let calls_before = manager.port().calls.len();
        assert!(manager.republish(&light_input()).expect("republish"));
        assert_eq!(manager.state().serial, 2);
        assert_eq!(manager.port().calls.len(), calls_before + 1);
        assert!(matches!(
            manager.port().calls.last(),
            Some(Call::Write { window: WINDOW, .. })
        ));
    }

    #[test]
    fn manager_exposes_wake_fd_for_reactor_registration() {
        let manager = claimed();
        assert_eq!(manager.wake_fd(), Some(WAKE_FD));
    }

    #[test]
    fn readable_wake_without_clear_publishes_nothing() {
        let mut manager = claimed();
        let calls_before = manager.port().calls.len();
        assert!(!manager.on_manager_readable().expect("wake"));
        assert_eq!(manager.ownership(), ManagerOwnership::Owned);
        assert_eq!(manager.port().calls.len(), calls_before);
    }

    #[test]
    fn readable_wake_with_clear_marks_lost_then_republish_is_refused() {
        let mut manager = claimed();
        manager
            .port
            .pending_clears
            .push(clear(WINDOW, XSETTINGS_SELECTION));
        assert!(manager.on_manager_readable().expect("wake"));
        assert_eq!(manager.ownership(), ManagerOwnership::Lost);
        let calls_before = manager.port().calls.len();
        assert!(!manager.republish(&light_input()).expect("republish"));
        assert_eq!(manager.port().calls.len(), calls_before);
    }

    #[test]
    fn selection_clear_arriving_during_settings_write_is_seen_before_publish_returns() {
        let mut manager = claimed();
        manager.port.clear_during_write = Some(clear(WINDOW, XSETTINGS_SELECTION));
        let changed = published_settings(&light_input());
        assert!(manager.publish(&changed).expect("publish"));
        assert_eq!(manager.ownership(), ManagerOwnership::Lost);
        assert!(!manager.publish(&changed).expect("publish after loss"));
    }

    #[test]
    fn publish_after_queued_selection_clear_is_refused_without_prior_drain() {
        let mut manager = claimed();
        manager
            .port
            .pending_clears
            .push(clear(WINDOW, XSETTINGS_SELECTION));
        let calls_before = manager.port().calls.len();
        let changed = published_settings(&light_input());
        assert!(!manager.publish(&changed).expect("publish"));
        assert_eq!(manager.port().calls.len(), calls_before);
        assert_eq!(manager.ownership(), ManagerOwnership::Lost);
    }

    #[test]
    fn lost_manager_does_not_republish() {
        let mut manager = claimed();
        manager
            .port
            .pending_clears
            .push(clear(WINDOW, XSETTINGS_SELECTION));
        let calls_before = manager.port().calls.len();
        assert!(!manager.republish(&light_input()).expect("republish"));
        assert_eq!(manager.ownership(), ManagerOwnership::Lost);
        assert_eq!(manager.port().calls.len(), calls_before);
        assert_eq!(manager.state().serial, 1);
    }
}
