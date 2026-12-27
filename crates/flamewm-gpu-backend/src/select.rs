//! Backend ranking and fallback. Given a setting and one probe result per GPU backend, pick the
//! active backend and record every attempt.
//!
//! Chains (each walks left to right and stops at the first usable backend):
//!
//! - `auto`: vulkan, opengl, cpu
//! - `vulkan`: vulkan, opengl, cpu (a missing Vulkan never falls through to nothing)
//! - `opengl`: opengl, cpu (never upgrades to Vulkan)
//! - `cpu`: cpu
//!
//! CPU is the last resort and is not probed or checked against [`Requirements`]: it always works.

use crate::caps::{BackendCapabilities, Feature, FeatureSet, SyncSupport};
use crate::config::BackendSetting;
use crate::error::{ProbeError, Shortfall, Unusable};
use crate::kind::BackendKind;

/// One backend's probe outcome, as supplied by the implementing crate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Probe {
    Available(BackendCapabilities),
    Failed(ProbeError),
}

/// What the compositor needs from a GPU backend. A backend that fails any of these is skipped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Requirements {
    /// Client dmabufs must be importable.
    pub dmabuf_import: bool,
    /// Dmabufs must be exportable (screencopy zero-copy).
    pub dmabuf_export: bool,
    /// Every listed feature must be present.
    pub features: FeatureSet,
    /// Minimum sync strength.
    pub min_sync: SyncSupport,
    /// Minimum texture edge. `0` means no requirement.
    pub min_texture_side: u32,
    /// Fourccs that must be listed in the import table.
    pub formats: Vec<u32>,
}

impl Requirements {
    /// What the compositor needs today: dmabuf import, readback for screencopy, implicit sync.
    /// No texture size or fourcc is required yet.
    #[must_use]
    pub fn compositor() -> Self {
        Self {
            dmabuf_import: true,
            dmabuf_export: false,
            features: FeatureSet::from_iter([Feature::Readback]),
            min_sync: SyncSupport::Implicit,
            min_texture_side: 0,
            formats: Vec::new(),
        }
    }

    /// Checks one probed backend against these requirements, reporting the first shortfall.
    ///
    /// # Errors
    ///
    /// Returns the first [`Shortfall`] found.
    pub fn check(&self, caps: &BackendCapabilities) -> Result<(), Shortfall> {
        if self.dmabuf_import && (!caps.external_memory.dmabuf_import || caps.formats.is_empty()) {
            return Err(Shortfall::DmabufImport);
        }
        if self.dmabuf_export && !caps.external_memory.dmabuf_export {
            return Err(Shortfall::DmabufExport);
        }
        for feature in self.features.iter() {
            if !caps.features.contains(feature) {
                return Err(Shortfall::Feature(feature));
            }
        }
        if caps.sync < self.min_sync {
            return Err(Shortfall::Sync {
                have: caps.sync,
                need: self.min_sync,
            });
        }
        if caps.max_texture_side < self.min_texture_side {
            return Err(Shortfall::TextureSide {
                have: caps.max_texture_side,
                need: self.min_texture_side,
            });
        }
        for &fourcc in &self.formats {
            if !caps.formats.has_format(fourcc) {
                return Err(Shortfall::Format { fourcc });
            }
        }
        Ok(())
    }
}

/// The backends tried for a setting, in order. Every chain ends with [`BackendKind::Cpu`].
#[must_use]
pub fn chain(requested: BackendSetting) -> &'static [BackendKind] {
    match requested {
        BackendSetting::Auto | BackendSetting::Vulkan => {
            &[BackendKind::Vulkan, BackendKind::OpenGl, BackendKind::Cpu]
        }
        BackendSetting::OpenGl => &[BackendKind::OpenGl, BackendKind::Cpu],
        BackendSetting::Cpu => &[BackendKind::Cpu],
    }
}

/// One step of the selection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attempt {
    pub kind: BackendKind,
    /// `Ok` for the backend that was selected, `Err` for each rejection before it.
    pub outcome: Result<(), Unusable>,
}

/// The outcome of [`select`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selection {
    pub requested: BackendSetting,
    pub active: BackendKind,
    /// Every backend tried, in order, ending with the active one.
    pub attempts: Vec<Attempt>,
    /// The capabilities of the active backend (the CPU capabilities when `active` is CPU).
    pub capabilities: BackendCapabilities,
}

impl Selection {
    /// True when the active backend is not the first one the chain tried.
    #[must_use]
    pub fn fell_back(&self) -> bool {
        chain(self.requested).first() != Some(&self.active)
    }

    /// One line for the log, in this form:
    /// `FLAMEWM_RENDER_BACKEND requested=auto active=opengl fallback=true device=Foo_Bar reasons=vulkan:not-implemented`
    ///
    /// `reasons` appears only when at least one backend was rejected. Whitespace and control
    /// characters in the device name become underscores so the line stays one parseable line.
    #[must_use]
    pub fn log_line(&self) -> String {
        let device = self.capabilities.device.as_ref().map_or_else(
            || "none".to_owned(),
            |device| {
                device
                    .name
                    .chars()
                    .map(|c| {
                        if c.is_whitespace() || c.is_control() {
                            '_'
                        } else {
                            c
                        }
                    })
                    .collect::<String>()
            },
        );
        let mut line = format!(
            "FLAMEWM_RENDER_BACKEND requested={} active={} fallback={} device={}",
            self.requested.as_str(),
            self.active.as_str(),
            self.fell_back(),
            device
        );
        let reasons: Vec<String> = self
            .attempts
            .iter()
            .filter_map(|attempt| match &attempt.outcome {
                Err(reason) => Some(format!("{}:{}", attempt.kind.as_str(), reason.code())),
                Ok(()) => None,
            })
            .collect();
        if !reasons.is_empty() {
            line.push_str(" reasons=");
            line.push_str(&reasons.join(","));
        }
        line
    }
}

fn evaluate(
    kind: BackendKind,
    probes: &[(BackendKind, Probe)],
    requirements: &Requirements,
) -> Result<BackendCapabilities, Unusable> {
    if kind == BackendKind::Cpu {
        return Ok(BackendCapabilities::cpu());
    }
    let probe = probes
        .iter()
        .find(|(probed, _)| *probed == kind)
        .map(|(_, probe)| probe);
    match probe {
        None => Err(Unusable::Probe(ProbeError::NotProbed)),
        Some(Probe::Failed(error)) => Err(Unusable::Probe(error.clone())),
        Some(Probe::Available(caps)) => {
            if caps.kind != kind {
                return Err(Unusable::Probe(ProbeError::Driver {
                    detail: format!(
                        "probe for {} reported {}",
                        kind.as_str(),
                        caps.kind.as_str()
                    ),
                }));
            }
            caps.validate().map_err(Unusable::Probe)?;
            requirements.check(caps).map_err(Unusable::Missing)?;
            Ok(caps.clone())
        }
    }
}

/// Picks the active backend for `requested`.
///
/// Walks [`chain`] in order. A GPU backend is used when its probe is available, passes
/// [`BackendCapabilities::validate`], and meets `requirements`. Anything else is recorded as an
/// [`Attempt`] and the walk continues. The result always has an active backend: the chain ends
/// with CPU, which cannot fail.
#[must_use]
pub fn select(
    requested: BackendSetting,
    probes: &[(BackendKind, Probe)],
    requirements: &Requirements,
) -> Selection {
    let mut attempts = Vec::new();
    for &kind in chain(requested) {
        match evaluate(kind, probes, requirements) {
            Ok(capabilities) => {
                attempts.push(Attempt {
                    kind,
                    outcome: Ok(()),
                });
                return Selection {
                    requested,
                    active: kind,
                    attempts,
                    capabilities,
                };
            }
            Err(reason) => attempts.push(Attempt {
                kind,
                outcome: Err(reason),
            }),
        }
    }
    // Unreachable: every chain ends with CPU, which returns above. Kept so the function is total.
    attempts.push(Attempt {
        kind: BackendKind::Cpu,
        outcome: Ok(()),
    });
    Selection {
        requested,
        active: BackendKind::Cpu,
        attempts,
        capabilities: BackendCapabilities::cpu(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::caps::{DeviceInfo, DeviceKind, ExternalMemory, FormatTable};

    const XRGB8888: u32 = 0x3432_5258;

    fn device(name: &str) -> DeviceInfo {
        DeviceInfo {
            name: name.to_owned(),
            vendor_id: 0x10de,
            device_id: 0x25a0,
            kind: DeviceKind::Discrete,
        }
    }

    fn caps(kind: BackendKind, name: &str) -> BackendCapabilities {
        let mut formats = FormatTable::new();
        formats.insert(XRGB8888, 0);
        BackendCapabilities {
            kind,
            device: Some(device(name)),
            formats,
            features: FeatureSet::from_iter([Feature::Readback, Feature::Blit]),
            external_memory: ExternalMemory {
                dmabuf_import: true,
                dmabuf_export: true,
                opaque_fd: true,
            },
            sync: SyncSupport::ExplicitSyncFd,
            max_texture_side: 16384,
        }
    }

    fn vulkan_ok() -> (BackendKind, Probe) {
        (
            BackendKind::Vulkan,
            Probe::Available(caps(BackendKind::Vulkan, "Real GPU")),
        )
    }

    fn gl_ok() -> (BackendKind, Probe) {
        (
            BackendKind::OpenGl,
            Probe::Available(caps(BackendKind::OpenGl, "Real GPU")),
        )
    }

    fn vulkan_not_implemented() -> (BackendKind, Probe) {
        (
            BackendKind::Vulkan,
            Probe::Failed(ProbeError::NotImplemented),
        )
    }

    fn reasons(selection: &Selection) -> Vec<String> {
        selection
            .attempts
            .iter()
            .filter_map(|a| a.outcome.as_ref().err().map(Unusable::code))
            .collect()
    }

    #[test]
    fn chains_match_the_documented_fallback_order() {
        assert_eq!(
            chain(BackendSetting::Auto),
            &[BackendKind::Vulkan, BackendKind::OpenGl, BackendKind::Cpu]
        );
        assert_eq!(
            chain(BackendSetting::Vulkan),
            &[BackendKind::Vulkan, BackendKind::OpenGl, BackendKind::Cpu]
        );
        assert_eq!(
            chain(BackendSetting::OpenGl),
            &[BackendKind::OpenGl, BackendKind::Cpu]
        );
        assert_eq!(chain(BackendSetting::Cpu), &[BackendKind::Cpu]);
    }

    #[test]
    fn every_chain_ends_in_cpu() {
        for setting in [
            BackendSetting::Auto,
            BackendSetting::Cpu,
            BackendSetting::OpenGl,
            BackendSetting::Vulkan,
        ] {
            assert_eq!(chain(setting).last(), Some(&BackendKind::Cpu));
        }
    }

    #[test]
    fn auto_prefers_vulkan_when_it_is_usable() {
        let selection = select(
            BackendSetting::Auto,
            &[vulkan_ok(), gl_ok()],
            &Requirements::compositor(),
        );
        assert_eq!(selection.active, BackendKind::Vulkan);
        assert!(!selection.fell_back());
        assert_eq!(reasons(&selection), Vec::<String>::new());
        assert_eq!(selection.capabilities.kind, BackendKind::Vulkan);
    }

    #[test]
    fn auto_falls_back_to_opengl_when_vulkan_is_not_implemented() {
        let selection = select(
            BackendSetting::Auto,
            &[vulkan_not_implemented(), gl_ok()],
            &Requirements::compositor(),
        );
        assert_eq!(selection.active, BackendKind::OpenGl);
        assert!(selection.fell_back());
        assert_eq!(reasons(&selection), vec!["not-implemented".to_owned()]);
        assert_eq!(
            selection.log_line(),
            "FLAMEWM_RENDER_BACKEND requested=auto active=opengl fallback=true device=Real_GPU reasons=vulkan:not-implemented"
        );
    }

    #[test]
    fn auto_falls_to_cpu_when_no_gpu_is_usable() {
        let selection = select(
            BackendSetting::Auto,
            &[
                vulkan_not_implemented(),
                (BackendKind::OpenGl, Probe::Failed(ProbeError::NoDisplay)),
            ],
            &Requirements::compositor(),
        );
        assert_eq!(selection.active, BackendKind::Cpu);
        assert!(selection.fell_back());
        assert_eq!(
            reasons(&selection),
            vec!["not-implemented".to_owned(), "no-display".to_owned()]
        );
        assert_eq!(selection.capabilities, BackendCapabilities::cpu());
    }

    #[test]
    fn missing_probe_is_recorded_as_not_probed() {
        let selection = select(BackendSetting::Auto, &[], &Requirements::compositor());
        assert_eq!(selection.active, BackendKind::Cpu);
        assert_eq!(
            reasons(&selection),
            vec!["not-probed".to_owned(), "not-probed".to_owned()]
        );
    }

    #[test]
    fn opengl_request_never_selects_vulkan() {
        let selection = select(
            BackendSetting::OpenGl,
            &[vulkan_ok(), gl_ok()],
            &Requirements::compositor(),
        );
        assert_eq!(selection.active, BackendKind::OpenGl);
        assert!(
            !selection
                .attempts
                .iter()
                .any(|a| a.kind == BackendKind::Vulkan)
        );
        assert!(!selection.fell_back());
    }

    #[test]
    fn opengl_request_falls_to_cpu_not_vulkan() {
        let selection = select(
            BackendSetting::OpenGl,
            &[
                vulkan_ok(),
                (BackendKind::OpenGl, Probe::Failed(ProbeError::NoDevice)),
            ],
            &Requirements::compositor(),
        );
        assert_eq!(selection.active, BackendKind::Cpu);
        assert!(selection.fell_back());
        assert!(
            !selection
                .attempts
                .iter()
                .any(|a| a.kind == BackendKind::Vulkan)
        );
    }

    #[test]
    fn vulkan_request_falls_back_to_opengl_and_says_why() {
        let selection = select(
            BackendSetting::Vulkan,
            &[vulkan_not_implemented(), gl_ok()],
            &Requirements::compositor(),
        );
        assert_eq!(selection.requested, BackendSetting::Vulkan);
        assert_eq!(selection.active, BackendKind::OpenGl);
        assert!(selection.fell_back());
        assert!(
            selection
                .log_line()
                .contains("requested=vulkan active=opengl")
        );
        assert!(
            selection
                .log_line()
                .contains("reasons=vulkan:not-implemented")
        );
    }

    #[test]
    fn cpu_request_ignores_gpu_probes_and_is_not_a_fallback() {
        let selection = select(
            BackendSetting::Cpu,
            &[vulkan_ok(), gl_ok()],
            &Requirements::compositor(),
        );
        assert_eq!(selection.active, BackendKind::Cpu);
        assert_eq!(selection.attempts.len(), 1);
        assert!(!selection.fell_back());
        assert_eq!(
            selection.log_line(),
            "FLAMEWM_RENDER_BACKEND requested=cpu active=cpu fallback=false device=cpu"
        );
    }

    #[test]
    fn software_gl_renderer_is_refused_and_logged() {
        let llvmpipe = (
            BackendKind::OpenGl,
            Probe::Available(caps(BackendKind::OpenGl, "llvmpipe (LLVM 19.1, 256 bits)")),
        );
        let selection = select(
            BackendSetting::OpenGl,
            &[llvmpipe],
            &Requirements::compositor(),
        );
        assert_eq!(selection.active, BackendKind::Cpu);
        assert_eq!(reasons(&selection), vec!["software-renderer".to_owned()]);
    }

    #[test]
    fn gpu_without_dmabuf_import_is_a_shortfall() {
        let mut no_import = caps(BackendKind::OpenGl, "Real GPU");
        no_import.external_memory.dmabuf_import = false;
        let selection = select(
            BackendSetting::OpenGl,
            &[(BackendKind::OpenGl, Probe::Available(no_import))],
            &Requirements::compositor(),
        );
        assert_eq!(selection.active, BackendKind::Cpu);
        assert_eq!(reasons(&selection), vec!["no-dmabuf-import".to_owned()]);
    }

    #[test]
    fn dmabuf_import_with_no_listed_formats_is_a_shortfall() {
        let mut empty = caps(BackendKind::OpenGl, "Real GPU");
        empty.formats = FormatTable::new();
        let requirements = Requirements::compositor();
        assert_eq!(requirements.check(&empty), Err(Shortfall::DmabufImport));
    }

    #[test]
    fn weak_sync_is_a_shortfall_with_both_levels_named() {
        let mut weak = caps(BackendKind::OpenGl, "Real GPU");
        weak.sync = SyncSupport::None;
        assert_eq!(
            Requirements::compositor().check(&weak),
            Err(Shortfall::Sync {
                have: SyncSupport::None,
                need: SyncSupport::Implicit
            })
        );
    }

    #[test]
    fn missing_required_feature_is_a_shortfall() {
        let mut requirements = Requirements::compositor();
        requirements.features = FeatureSet::from_iter([Feature::MultiDevice]);
        assert_eq!(
            requirements.check(&caps(BackendKind::Vulkan, "Real GPU")),
            Err(Shortfall::Feature(Feature::MultiDevice))
        );
    }

    #[test]
    fn texture_side_and_fourcc_requirements_are_checked() {
        let mut requirements = Requirements::compositor();
        requirements.min_texture_side = 32768;
        assert_eq!(
            requirements.check(&caps(BackendKind::Vulkan, "Real GPU")),
            Err(Shortfall::TextureSide {
                have: 16384,
                need: 32768
            })
        );
        let mut by_format = Requirements::compositor();
        by_format.formats = vec![0x3432_4241];
        assert_eq!(
            by_format.check(&caps(BackendKind::Vulkan, "Real GPU")),
            Err(Shortfall::Format {
                fourcc: 0x3432_4241
            })
        );
    }

    #[test]
    fn export_requirement_is_checked_when_asked() {
        let mut requirements = Requirements::compositor();
        requirements.dmabuf_export = true;
        let mut no_export = caps(BackendKind::Vulkan, "Real GPU");
        no_export.external_memory.dmabuf_export = false;
        assert_eq!(requirements.check(&no_export), Err(Shortfall::DmabufExport));
        assert_eq!(
            requirements.check(&caps(BackendKind::Vulkan, "Real GPU")),
            Ok(())
        );
    }

    #[test]
    fn probe_reporting_the_wrong_kind_is_rejected() {
        let wrong = (
            BackendKind::Vulkan,
            Probe::Available(caps(BackendKind::OpenGl, "Real GPU")),
        );
        let selection = select(
            BackendSetting::Vulkan,
            &[wrong, gl_ok()],
            &Requirements::compositor(),
        );
        assert_eq!(selection.active, BackendKind::OpenGl);
        assert_eq!(reasons(&selection), vec!["driver-error".to_owned()]);
    }

    #[test]
    fn probe_with_no_device_is_rejected_by_validate() {
        let mut headless = caps(BackendKind::Vulkan, "Real GPU");
        headless.device = None;
        let selection = select(
            BackendSetting::Vulkan,
            &[(BackendKind::Vulkan, Probe::Available(headless)), gl_ok()],
            &Requirements::compositor(),
        );
        assert_eq!(selection.active, BackendKind::OpenGl);
        assert_eq!(reasons(&selection), vec!["no-device".to_owned()]);
    }

    #[test]
    fn log_line_names_every_rejection_in_order() {
        let selection = select(
            BackendSetting::Auto,
            &[
                (
                    BackendKind::Vulkan,
                    Probe::Failed(ProbeError::LibraryMissing {
                        library: "libvulkan.so.1".to_owned(),
                    }),
                ),
                (BackendKind::OpenGl, Probe::Failed(ProbeError::NoDevice)),
            ],
            &Requirements::compositor(),
        );
        assert_eq!(
            selection.log_line(),
            "FLAMEWM_RENDER_BACKEND requested=auto active=cpu fallback=true device=cpu reasons=vulkan:library-missing,opengl:no-device"
        );
    }

    #[test]
    fn attempts_end_with_the_active_backend() {
        let selection = select(
            BackendSetting::Auto,
            &[vulkan_not_implemented(), gl_ok()],
            &Requirements::compositor(),
        );
        let last = selection.attempts.last().expect("at least one attempt");
        assert_eq!(last.kind, selection.active);
        assert!(last.outcome.is_ok());
    }

    #[test]
    fn selecting_is_deterministic_for_the_same_inputs() {
        let probes = [vulkan_not_implemented(), gl_ok()];
        let first = select(BackendSetting::Auto, &probes, &Requirements::compositor());
        let second = select(BackendSetting::Auto, &probes, &Requirements::compositor());
        assert_eq!(first, second);
    }

    #[test]
    fn compositor_requirements_accept_a_full_gpu() {
        let requirements = Requirements::compositor();
        assert_eq!(
            requirements.check(&caps(BackendKind::OpenGl, "Real GPU")),
            Ok(())
        );
        assert!(requirements.dmabuf_import);
        assert_eq!(requirements.min_sync, SyncSupport::Implicit);
    }
}
