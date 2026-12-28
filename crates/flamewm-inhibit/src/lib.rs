//! Inhibitions that hold the idle lock and display-off back while a client needs the screen on.
//!
//! A client takes an inhibition over the session bus (see [`connect`]) and releases it with the
//! cookie it was given. While at least one is held, the window manager or compositor running the
//! session:
//! - arms no idle lock,
//! - keeps the outputs on (no display-off), and
//! - on X11, raises its MIT-SCREEN-SAVER suspend count so the X screen saver does not blank them.
//!
//! Each inhibition belongs to the unique bus name that made it. The service drops that name's
//! inhibitions when the name leaves the bus, so a client that exits cannot hold the screen on.
//! The held set is process-wide: one session runs per process.

mod service;
mod table;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use table::{LimitReached, Table};

pub use service::{InhibitService, Ready, connect};

static TABLE: Mutex<Table> = Mutex::new(Table::new());
/// Mirrors [`Table::is_held`] for the per-turn readers, which then never take the lock.
static HELD: AtomicBool = AtomicBool::new(false);

fn table() -> MutexGuard<'static, Table> {
    TABLE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Runs `change` on the table and republishes whether anything is still held.
fn with_table<T>(change: impl FnOnce(&mut Table) -> T) -> T {
    let mut table = table();
    let result = change(&mut table);
    HELD.store(table.is_held(), Ordering::Relaxed);
    result
}

/// Takes an inhibition for `owner`, a unique bus name.
pub(crate) fn add(owner: &str) -> Result<u32, LimitReached> {
    with_table(|table| table.add(owner))
}

/// Releases the inhibition `cookie` held by `owner`. Returns whether it existed.
pub(crate) fn remove(owner: &str, cookie: u32) -> bool {
    with_table(|table| table.remove(owner, cookie))
}

/// Releases everything `owner` holds, when that bus name leaves the bus.
pub(crate) fn release_owner(owner: &str) -> usize {
    with_table(|table| table.release_owner(owner))
}

/// Drops every inhibition. Used when the bus is lost, because the owners can no longer be tracked.
pub(crate) fn clear() {
    with_table(Table::clear);
}

/// Whether any client holds an inhibition. Lock-free; read once per loop turn.
#[must_use]
pub fn is_inhibited() -> bool {
    HELD.load(Ordering::Relaxed)
}
