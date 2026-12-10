//! The stored `renderBackend` setting, the legacy `renderAcceleration` key, and the environment
//! overrides. [`resolve`] combines them into one [`BackendSetting`] and records where it came from.
//!
//! Precedence, first match wins:
//!
//! 1. `FLAMEWM_GPU=0` forces [`BackendSetting::Cpu`]. It beats everything, including a test
//!    override.
//! 2. `FLAMEWM_RENDER_BACKEND` (testing only) sets the value directly.
//! 3. `FLAMEWM_GPU=1` turns a stored `cpu` into `auto`. A stored `opengl` or `vulkan` stands.
//! 4. The stored `renderBackend`, if present.
//! 5. The legacy `renderAcceleration`: `cpu` maps to `cpu`, `gpu` maps to `opengl` (so an existing
//!    opt-in keeps its meaning and does not start selecting Vulkan).
//! 6. The default, [`BackendSetting::Cpu`].

use crate::error::ConfigError;

/// The user-facing backend choice.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BackendSetting {
    /// Pick the best usable backend. Walks Vulkan, then GLES, then CPU.
    Auto,
    /// The software path. The default until the GPU gate passes.
    #[default]
    Cpu,
    /// GLES, falling back to CPU.
    OpenGl,
    /// Vulkan, falling back to GLES and then CPU.
    Vulkan,
}

impl BackendSetting {
    /// Reads a `renderBackend` value. Case and surrounding whitespace are ignored.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError::UnknownBackend`] for any other value.
    pub fn parse(value: &str) -> Result<Self, ConfigError> {
        match value.trim().to_ascii_lowercase().as_str() {
            "auto" => Ok(Self::Auto),
            "cpu" => Ok(Self::Cpu),
            "opengl" => Ok(Self::OpenGl),
            "vulkan" => Ok(Self::Vulkan),
            _ => Err(ConfigError::UnknownBackend {
                value: value.to_owned(),
            }),
        }
    }

    /// The canonical stored spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Cpu => "cpu",
            Self::OpenGl => "opengl",
            Self::Vulkan => "vulkan",
        }
    }
}

/// Reads a legacy `renderAcceleration` value: `cpu` becomes `cpu`, `gpu` becomes `opengl`.
///
/// # Errors
///
/// Returns [`ConfigError::UnknownLegacy`] for any other value. The legacy reader mapped unknown
/// values to CPU silently; the caller should log this error and then use CPU.
pub fn from_render_acceleration(value: &str) -> Result<BackendSetting, ConfigError> {
    match value.trim().to_ascii_lowercase().as_str() {
        "cpu" => Ok(BackendSetting::Cpu),
        "gpu" => Ok(BackendSetting::OpenGl),
        _ => Err(ConfigError::UnknownLegacy {
            value: value.to_owned(),
        }),
    }
}

/// Where the resolved value came from, for the log line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// Nothing was stored; the default applies.
    Default,
    /// The stored `renderBackend` key.
    RenderBackend,
    /// Migrated from the stored `renderAcceleration` key.
    MigratedRenderAcceleration,
    /// `FLAMEWM_GPU` decided it.
    EnvGpu,
    /// `FLAMEWM_RENDER_BACKEND` decided it.
    EnvRenderBackend,
}

/// The result of [`resolve`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Resolved {
    pub setting: BackendSetting,
    pub source: Source,
}

/// Stored settings values, as read from the settings file. `None` means the key is absent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stored<'a> {
    pub render_backend: Option<&'a str>,
    pub render_acceleration: Option<&'a str>,
}

/// Environment overrides. `None`, or an empty or blank value, means the variable is unset.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EnvOverrides<'a> {
    /// `FLAMEWM_GPU`: `0` or `1`.
    pub flamewm_gpu: Option<&'a str>,
    /// `FLAMEWM_RENDER_BACKEND`: one of the four setting names.
    pub render_backend: Option<&'a str>,
}

fn present(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

/// Combines stored settings and environment overrides using the precedence in the module docs.
///
/// # Errors
///
/// Returns the first [`ConfigError`] found among the values that are consulted. A bad stored
/// value is an error even when an environment override would win, so the operator sees it.
pub fn resolve(stored: Stored<'_>, env: EnvOverrides<'_>) -> Result<Resolved, ConfigError> {
    let (base, base_source) = match (stored.render_backend, stored.render_acceleration) {
        (Some(value), _) => (BackendSetting::parse(value)?, Source::RenderBackend),
        (None, Some(value)) => (
            from_render_acceleration(value)?,
            Source::MigratedRenderAcceleration,
        ),
        (None, None) => (BackendSetting::default(), Source::Default),
    };

    let gpu = match present(env.flamewm_gpu) {
        None => None,
        Some("0") => Some(false),
        Some("1") => Some(true),
        Some(other) => {
            return Err(ConfigError::UnknownOverride {
                key: "FLAMEWM_GPU",
                value: other.to_owned(),
            });
        }
    };
    if gpu == Some(false) {
        return Ok(Resolved {
            setting: BackendSetting::Cpu,
            source: Source::EnvGpu,
        });
    }

    if let Some(value) = present(env.render_backend) {
        let setting = BackendSetting::parse(value).map_err(|_| ConfigError::UnknownOverride {
            key: "FLAMEWM_RENDER_BACKEND",
            value: value.to_owned(),
        })?;
        return Ok(Resolved {
            setting,
            source: Source::EnvRenderBackend,
        });
    }

    if gpu == Some(true) && base == BackendSetting::Cpu {
        return Ok(Resolved {
            setting: BackendSetting::Auto,
            source: Source::EnvGpu,
        });
    }

    Ok(Resolved {
        setting: base,
        source: base_source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stored<'a>(
        render_backend: Option<&'a str>,
        render_acceleration: Option<&'a str>,
    ) -> Stored<'a> {
        Stored {
            render_backend,
            render_acceleration,
        }
    }

    fn env<'a>(flamewm_gpu: Option<&'a str>, render_backend: Option<&'a str>) -> EnvOverrides<'a> {
        EnvOverrides {
            flamewm_gpu,
            render_backend,
        }
    }

    #[test]
    fn parse_ignores_case_and_surrounding_space() {
        assert_eq!(BackendSetting::parse(" Auto "), Ok(BackendSetting::Auto));
        assert_eq!(BackendSetting::parse("CPU"), Ok(BackendSetting::Cpu));
        assert_eq!(BackendSetting::parse("OpenGL"), Ok(BackendSetting::OpenGl));
        assert_eq!(BackendSetting::parse("vulkan"), Ok(BackendSetting::Vulkan));
    }

    #[test]
    fn parse_rejects_unknown_names_and_keeps_the_value() {
        assert_eq!(
            BackendSetting::parse("gles"),
            Err(ConfigError::UnknownBackend {
                value: "gles".to_owned()
            })
        );
        assert!(BackendSetting::parse("").is_err());
    }

    #[test]
    fn as_str_round_trips_through_parse() {
        for setting in [
            BackendSetting::Auto,
            BackendSetting::Cpu,
            BackendSetting::OpenGl,
            BackendSetting::Vulkan,
        ] {
            assert_eq!(BackendSetting::parse(setting.as_str()), Ok(setting));
        }
    }

    #[test]
    fn default_setting_is_cpu() {
        assert_eq!(BackendSetting::default(), BackendSetting::Cpu);
    }

    #[test]
    fn legacy_cpu_maps_to_cpu_and_gpu_maps_to_opengl() {
        assert_eq!(from_render_acceleration("cpu"), Ok(BackendSetting::Cpu));
        assert_eq!(
            from_render_acceleration(" GPU "),
            Ok(BackendSetting::OpenGl)
        );
        assert_eq!(
            from_render_acceleration("vulkan"),
            Err(ConfigError::UnknownLegacy {
                value: "vulkan".to_owned()
            })
        );
    }

    #[test]
    fn nothing_stored_and_no_env_resolves_to_default_cpu() {
        let resolved = resolve(Stored::default(), EnvOverrides::default()).unwrap();
        assert_eq!(
            resolved,
            Resolved {
                setting: BackendSetting::Cpu,
                source: Source::Default
            }
        );
    }

    #[test]
    fn stored_render_backend_is_used() {
        let resolved = resolve(stored(Some("vulkan"), None), EnvOverrides::default()).unwrap();
        assert_eq!(resolved.setting, BackendSetting::Vulkan);
        assert_eq!(resolved.source, Source::RenderBackend);
    }

    #[test]
    fn render_backend_beats_the_legacy_key() {
        let resolved = resolve(stored(Some("auto"), Some("cpu")), EnvOverrides::default()).unwrap();
        assert_eq!(resolved.setting, BackendSetting::Auto);
        assert_eq!(resolved.source, Source::RenderBackend);
    }

    #[test]
    fn legacy_gpu_migrates_to_opengl_not_auto() {
        let resolved = resolve(stored(None, Some("gpu")), EnvOverrides::default()).unwrap();
        assert_eq!(resolved.setting, BackendSetting::OpenGl);
        assert_eq!(resolved.source, Source::MigratedRenderAcceleration);
    }

    #[test]
    fn bad_stored_value_is_an_error_even_with_an_env_override() {
        let result = resolve(stored(Some("metal"), None), env(Some("0"), None));
        assert!(matches!(result, Err(ConfigError::UnknownBackend { .. })));
    }

    #[test]
    fn env_gpu_zero_forces_cpu_over_everything() {
        let resolved =
            resolve(stored(Some("vulkan"), None), env(Some("0"), Some("opengl"))).unwrap();
        assert_eq!(
            resolved,
            Resolved {
                setting: BackendSetting::Cpu,
                source: Source::EnvGpu
            }
        );
    }

    #[test]
    fn env_render_backend_beats_stored_value() {
        let resolved = resolve(stored(Some("cpu"), None), env(None, Some("Vulkan"))).unwrap();
        assert_eq!(resolved.setting, BackendSetting::Vulkan);
        assert_eq!(resolved.source, Source::EnvRenderBackend);
    }

    #[test]
    fn env_gpu_one_turns_stored_cpu_into_auto() {
        let resolved = resolve(stored(Some("cpu"), None), env(Some("1"), None)).unwrap();
        assert_eq!(resolved.setting, BackendSetting::Auto);
        assert_eq!(resolved.source, Source::EnvGpu);
    }

    #[test]
    fn env_gpu_one_keeps_a_stored_opengl_or_vulkan_choice() {
        let gl = resolve(stored(Some("opengl"), None), env(Some("1"), None)).unwrap();
        assert_eq!(gl.setting, BackendSetting::OpenGl);
        let vk = resolve(stored(Some("vulkan"), None), env(Some("1"), None)).unwrap();
        assert_eq!(vk.setting, BackendSetting::Vulkan);
    }

    #[test]
    fn env_gpu_one_with_no_stored_value_turns_default_cpu_into_auto() {
        let resolved = resolve(Stored::default(), env(Some("1"), None)).unwrap();
        assert_eq!(resolved.setting, BackendSetting::Auto);
    }

    #[test]
    fn bad_env_gpu_value_is_named_in_the_error() {
        let result = resolve(Stored::default(), env(Some("yes"), None));
        assert_eq!(
            result,
            Err(ConfigError::UnknownOverride {
                key: "FLAMEWM_GPU",
                value: "yes".to_owned()
            })
        );
    }

    #[test]
    fn bad_env_render_backend_value_is_named_in_the_error() {
        let result = resolve(Stored::default(), env(None, Some("metal")));
        assert_eq!(
            result,
            Err(ConfigError::UnknownOverride {
                key: "FLAMEWM_RENDER_BACKEND",
                value: "metal".to_owned()
            })
        );
    }

    #[test]
    fn blank_env_values_count_as_unset() {
        let resolved = resolve(stored(Some("auto"), None), env(Some("  "), Some(""))).unwrap();
        assert_eq!(resolved.setting, BackendSetting::Auto);
        assert_eq!(resolved.source, Source::RenderBackend);
    }
}
