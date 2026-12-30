//! Engine-neutral contracts shared by `FlameWM` product code and a window-manager engine.
//!
//! This crate intentionally contains no X11, D-Bus, `PulseAudio`, toolkit, or async-runtime
//! dependency. `FlameWM` backends implement the traits in [`ports`].

pub mod app_identity;
pub mod applications;
pub mod background;
pub mod blue_light;
pub mod blue_light_sun;
pub mod capabilities;
pub mod child_wait;
pub mod chord;
pub mod clipboard;
pub mod clock;
pub mod color;
pub mod config_store;
pub mod curl_get;
pub mod dependency_audit;
pub mod diag;
pub mod disk_io;
pub mod display;
pub mod error;
pub mod events;
pub mod failure_record;
pub mod format;
pub mod geometry;
pub mod graphics;
pub mod ids;
pub mod input;
pub mod keysym;
pub mod log_cap;
pub mod motion;
pub mod notify_send;
pub mod output_brightness;
pub mod panels;
pub mod paths;
pub mod pointer_controls;
pub mod ports;
pub mod render_backend;
pub mod repeat_log;
pub mod resource_mailbox;
pub mod resource_policy;
pub mod resource_sampler;
pub mod resource_status;
pub mod resource_worker;
pub mod rules;
pub mod safe_config;
pub mod session;
pub mod settings;
pub mod settings_groups;
pub mod shell;
pub mod shell_bootstrap;
pub mod shortcuts;
pub mod snapshot_gate;
pub mod switcher;
pub mod system;
pub mod uri;
pub mod user_dirs;
pub mod weather;
pub mod window;
pub mod wm_features;
pub mod workspace;
pub mod zoom;

pub use error::{ErrorCode, FlameError, FlameResult};
pub use geometry::{Point, Rect, Size};
pub use ids::{
    DesktopAppId, ModeId, OutputId, TaskEntryId, TransactionId, WindowRef, WorkspaceRef,
};

pub use panels::PanelEdge;
pub use system::{
    AudioEndpointKind, AudioEndpointSnapshot, AudioMuteAction, AudioSnapshot, AudioStreamSnapshot,
    AudioTarget, AudioVolumeAction, NetworkSecretRequestSnapshot,
};
