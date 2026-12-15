//! Backend-neutral GPU contract for the `FlameWM` compositor.
//!
//! The compositor draws through one of three backends: Vulkan, EGL/GLES, or software (CPU). This
//! crate defines the vocabulary they share, with no dependencies and no unsafe code:
//!
//! - [`BackendKind`]: the three backends and their ranking (Vulkan, then GLES, then CPU).
//! - [`BackendCapabilities`]: what one probed backend can do (device, DRM formats and modifiers,
//!   features, external memory, sync, texture limits).
//! - [`BackendSetting`] and [`config::resolve`]: the stored `renderBackend` key, the legacy
//!   `renderAcceleration` key, and the `FLAMEWM_GPU` / `FLAMEWM_RENDER_BACKEND` overrides.
//! - [`select::select`]: picks the active backend from probe results and the compositor's
//!   [`Requirements`], and records every attempt so the log line says why a fallback happened.
//! - [`ProbeError`], [`Shortfall`], [`Unusable`], [`ConfigError`]: the error taxonomy.
//!
//! Probing is the implementer's job. A Vulkan or EGL probe builds a [`select::Probe`] and hands it
//! to [`select::select`]; this crate never touches a driver.

pub mod caps;
pub mod config;
pub mod error;
pub mod kind;
pub mod select;

pub use caps::{
    BackendCapabilities, DeviceInfo, DeviceKind, ExternalMemory, Feature, FeatureSet, FormatTable,
    SyncSupport, is_software_name,
};
pub use config::{BackendSetting, EnvOverrides, Resolved, Source, Stored};
pub use error::{ConfigError, ProbeError, Shortfall, Unusable};
pub use kind::{BackendKind, RANKED};
pub use select::{Attempt, Probe, Requirements, Selection, chain, select};
