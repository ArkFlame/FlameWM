//! The error taxonomy. Three layers, so a log line can say exactly where a backend was rejected:
//!
//! - [`ConfigError`]: a settings or environment value could not be read.
//! - [`ProbeError`]: a backend could not be brought up (missing library, no device, software
//!   renderer, not implemented in this build).
//! - [`Shortfall`]: a backend probed fine but lacks something the compositor requires.
//!
//! [`Unusable`] joins the last two for one attempt. Each variant has a stable `code()` string
//! (lowercase, no spaces) for the single-line `FLAMEWM_RENDER_BACKEND` log.

use std::fmt;

use crate::caps::{Feature, SyncSupport};

/// A settings or environment value that cannot be read. The caller logs it and uses CPU.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfigError {
    /// `renderBackend` (or `FLAMEWM_RENDER_BACKEND`) is not one of the four names.
    UnknownBackend { value: String },
    /// `renderAcceleration` is neither `cpu` nor `gpu`.
    UnknownLegacy { value: String },
    /// An environment override holds a value it does not accept.
    UnknownOverride { key: &'static str, value: String },
}

/// A backend could not be brought up at all.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProbeError {
    /// A shared library (`libEGL.so.1`, `libvulkan.so.1`, ...) is absent or failed to load.
    LibraryMissing { library: String },
    /// The driver reported no usable device.
    NoDevice,
    /// The driver reported a device, but no display or surface can be created for it.
    NoDisplay,
    /// Context creation failed.
    ContextFailed { detail: String },
    /// A required extension is not advertised by the driver.
    MissingExtension { name: String },
    /// The device is a CPU rasterizer. It works, but it is not a GPU, so it is refused.
    SoftwareRenderer { name: String },
    /// This build has no implementation of the backend.
    NotImplemented,
    /// Selection was given no probe result for this backend.
    NotProbed,
    /// Any other driver failure.
    Driver { detail: String },
}

/// A probed backend lacks something the compositor requires.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Shortfall {
    /// Client dmabufs cannot be imported, or no import format is listed.
    DmabufImport,
    /// Dmabufs cannot be exported.
    DmabufExport,
    /// A required feature is absent.
    Feature(Feature),
    /// Sync is weaker than the minimum the compositor needs.
    Sync {
        have: SyncSupport,
        need: SyncSupport,
    },
    /// Texture edge is shorter than the compositor needs.
    TextureSide { have: u32, need: u32 },
    /// A required DRM fourcc is not listed.
    Format { fourcc: u32 },
}

/// Why one backend was not used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unusable {
    Probe(ProbeError),
    Missing(Shortfall),
}

impl ProbeError {
    /// Stable log code.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::LibraryMissing { .. } => "library-missing",
            Self::NoDevice => "no-device",
            Self::NoDisplay => "no-display",
            Self::ContextFailed { .. } => "context-failed",
            Self::MissingExtension { .. } => "missing-extension",
            Self::SoftwareRenderer { .. } => "software-renderer",
            Self::NotImplemented => "not-implemented",
            Self::NotProbed => "not-probed",
            Self::Driver { .. } => "driver-error",
        }
    }
}

impl Shortfall {
    /// Stable log code, for example `no-feature-readback` or `sync-none-below-implicit`.
    #[must_use]
    pub fn code(&self) -> String {
        match self {
            Self::DmabufImport => "no-dmabuf-import".to_owned(),
            Self::DmabufExport => "no-dmabuf-export".to_owned(),
            Self::Feature(feature) => format!("no-feature-{}", feature.as_str()),
            Self::Sync { have, need } => {
                format!("sync-{}-below-{}", have.as_str(), need.as_str())
            }
            Self::TextureSide { have, need } => format!("texture-side-{have}-below-{need}"),
            Self::Format { fourcc } => format!("no-format-{fourcc:08x}"),
        }
    }
}

impl Unusable {
    /// Stable log code for the whole rejection.
    #[must_use]
    pub fn code(&self) -> String {
        match self {
            Self::Probe(error) => error.code().to_owned(),
            Self::Missing(shortfall) => shortfall.code(),
        }
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownBackend { value } => write!(
                f,
                "unknown render backend {value:?}; expected auto, cpu, opengl or vulkan"
            ),
            Self::UnknownLegacy { value } => {
                write!(
                    f,
                    "unknown renderAcceleration {value:?}; expected cpu or gpu"
                )
            }
            Self::UnknownOverride { key, value } => {
                write!(f, "{key} has unknown value {value:?}")
            }
        }
    }
}

impl fmt::Display for ProbeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LibraryMissing { library } => write!(f, "library {library} is not available"),
            Self::NoDevice => f.write_str("no GPU device"),
            Self::NoDisplay => f.write_str("no display for the backend"),
            Self::ContextFailed { detail } => write!(f, "context creation failed: {detail}"),
            Self::MissingExtension { name } => write!(f, "required extension {name} is missing"),
            Self::SoftwareRenderer { name } => write!(f, "{name} is a software renderer"),
            Self::NotImplemented => f.write_str("backend is not implemented in this build"),
            Self::NotProbed => f.write_str("no probe result was supplied"),
            Self::Driver { detail } => write!(f, "driver error: {detail}"),
        }
    }
}

impl fmt::Display for Shortfall {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.code())
    }
}

impl fmt::Display for Unusable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Probe(error) => write!(f, "{error}"),
            Self::Missing(shortfall) => write!(f, "requirement not met: {shortfall}"),
        }
    }
}

impl std::error::Error for ConfigError {}
impl std::error::Error for ProbeError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_codes_are_single_lowercase_words() {
        let all = [
            ProbeError::LibraryMissing {
                library: "libEGL.so.1".to_owned(),
            },
            ProbeError::NoDevice,
            ProbeError::NoDisplay,
            ProbeError::ContextFailed {
                detail: "x".to_owned(),
            },
            ProbeError::MissingExtension {
                name: "EGL_EXT_image_dma_buf_import".to_owned(),
            },
            ProbeError::SoftwareRenderer {
                name: "llvmpipe".to_owned(),
            },
            ProbeError::NotImplemented,
            ProbeError::NotProbed,
            ProbeError::Driver {
                detail: "x".to_owned(),
            },
        ];
        for error in &all {
            let code = error.code();
            assert!(!code.is_empty());
            assert!(!code.contains(' '), "{code}");
            assert_eq!(code, code.to_ascii_lowercase());
        }
        assert_eq!(ProbeError::NotImplemented.code(), "not-implemented");
    }

    #[test]
    fn shortfall_codes_name_the_missing_thing() {
        assert_eq!(Shortfall::DmabufImport.code(), "no-dmabuf-import");
        assert_eq!(
            Shortfall::Feature(Feature::Readback).code(),
            "no-feature-readback"
        );
        assert_eq!(
            Shortfall::Sync {
                have: SyncSupport::None,
                need: SyncSupport::Implicit
            }
            .code(),
            "sync-none-below-implicit"
        );
        assert_eq!(
            Shortfall::TextureSide {
                have: 4096,
                need: 8192
            }
            .code(),
            "texture-side-4096-below-8192"
        );
        assert_eq!(
            Shortfall::Format {
                fourcc: 0x3432_5258
            }
            .code(),
            "no-format-34325258"
        );
    }

    #[test]
    fn unusable_code_delegates_to_its_layer() {
        assert_eq!(Unusable::Probe(ProbeError::NoDevice).code(), "no-device");
        assert_eq!(
            Unusable::Missing(Shortfall::DmabufImport).code(),
            "no-dmabuf-import"
        );
    }

    #[test]
    fn display_text_is_human_and_not_empty() {
        let config = ConfigError::UnknownBackend {
            value: "gl".to_owned(),
        };
        assert!(config.to_string().contains("\"gl\""));
        assert!(config.to_string().contains("vulkan"));
        let legacy = ConfigError::UnknownLegacy {
            value: "x".to_owned(),
        };
        assert!(legacy.to_string().contains("cpu or gpu"));
        let over = ConfigError::UnknownOverride {
            key: "FLAMEWM_GPU",
            value: "2".to_owned(),
        };
        assert_eq!(over.to_string(), "FLAMEWM_GPU has unknown value \"2\"");
        let probe = Unusable::Probe(ProbeError::SoftwareRenderer {
            name: "llvmpipe".to_owned(),
        });
        assert_eq!(probe.to_string(), "llvmpipe is a software renderer");
        let missing = Unusable::Missing(Shortfall::DmabufImport);
        assert_eq!(missing.to_string(), "requirement not met: no-dmabuf-import");
    }
}
