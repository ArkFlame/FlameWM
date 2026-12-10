//! The three compositor backends and their fixed ranking.

/// A compositor drawing backend. `Cpu` is the software path and always works.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BackendKind {
    Vulkan,
    OpenGl,
    Cpu,
}

/// Every backend, highest ranked first. Auto-selection walks this order.
pub const RANKED: [BackendKind; 3] = [BackendKind::Vulkan, BackendKind::OpenGl, BackendKind::Cpu];

impl BackendKind {
    /// The lowercase name used in settings values and log lines.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Vulkan => "vulkan",
            Self::OpenGl => "opengl",
            Self::Cpu => "cpu",
        }
    }

    /// Position in [`RANKED`]; lower is preferred.
    #[must_use]
    pub const fn rank(self) -> u8 {
        match self {
            Self::Vulkan => 0,
            Self::OpenGl => 1,
            Self::Cpu => 2,
        }
    }

    /// True for the hardware backends. `Cpu` is the only non-GPU backend.
    #[must_use]
    pub const fn is_gpu(self) -> bool {
        !matches!(self, Self::Cpu)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranking_is_vulkan_then_gl_then_cpu() {
        assert_eq!(
            RANKED,
            [BackendKind::Vulkan, BackendKind::OpenGl, BackendKind::Cpu]
        );
        let ranks: Vec<u8> = RANKED.iter().map(|k| k.rank()).collect();
        assert_eq!(ranks, vec![0, 1, 2]);
    }

    #[test]
    fn names_are_stable_settings_values() {
        assert_eq!(BackendKind::Vulkan.as_str(), "vulkan");
        assert_eq!(BackendKind::OpenGl.as_str(), "opengl");
        assert_eq!(BackendKind::Cpu.as_str(), "cpu");
    }

    #[test]
    fn only_cpu_is_not_a_gpu() {
        assert!(BackendKind::Vulkan.is_gpu());
        assert!(BackendKind::OpenGl.is_gpu());
        assert!(!BackendKind::Cpu.is_gpu());
    }
}
