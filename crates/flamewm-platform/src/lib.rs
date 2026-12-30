//! `FlameWM` product policy ported from the current native C++ implementation.
//!
//! This crate owns product semantics, not window-manager protocol state. The native `FlameWM` desktop backend
//! engine remains authoritative for windows, focus, stacking, work areas, EWMH/ICCCM and native
//! X11 resources.

pub mod chrome;
pub mod display;
pub mod host;
pub mod identity;
pub mod keyboard_layouts;
pub mod panel;
pub mod product;
pub mod resource_journal;
pub mod resource_lease;
pub mod resource_recovery;
pub mod scale;
pub mod services;
pub mod settings;
pub mod shake;
pub mod shortcuts;
pub mod slow_keys;
pub mod sticky_keys;
mod storage;
pub mod subprocess;
pub mod system;
pub mod task;
pub mod workspace;

#[cfg(test)]
mod bench_platform;
