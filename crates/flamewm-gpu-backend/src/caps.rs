//! What a probed backend can do. Pure data: probes fill it in, selection reads it.

use std::collections::{BTreeMap, BTreeSet};

use crate::error::ProbeError;
use crate::kind::BackendKind;

/// DRM "linear" modifier: a plain row-major layout every importer understands.
pub const DRM_FORMAT_MOD_LINEAR: u64 = 0;
/// DRM "invalid" modifier: means the implicit layout. It cannot be advertised as importable.
pub const DRM_FORMAT_MOD_INVALID: u64 = 0x00ff_ffff_ffff_ffff;

/// Substrings that mark a renderer as a CPU rasterizer. Matched case-insensitively.
const SOFTWARE_MARKERS: [&str; 5] = [
    "llvmpipe",
    "softpipe",
    "swrast",
    "software rasterizer",
    "lavapipe",
];

/// True when a device or renderer name names a CPU rasterizer (Mesa llvmpipe, softpipe, swrast,
/// the software rasterizer, or lavapipe for Vulkan). Those drivers work, but they are not GPUs.
#[must_use]
pub fn is_software_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    SOFTWARE_MARKERS.iter().any(|marker| lower.contains(marker))
}

/// Pairs of DRM fourcc and modifier a backend can import (and, where noted, export).
///
/// Stored as a sorted map so iteration order, equality and log output are deterministic.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FormatTable {
    formats: BTreeMap<u32, BTreeSet<u64>>,
}

impl FormatTable {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds one fourcc and modifier pair. Returns `true` only when the pair is new and valid.
    ///
    /// Fourcc `0` and [`DRM_FORMAT_MOD_INVALID`] are refused: neither names a layout that a
    /// importer can be asked for.
    pub fn insert(&mut self, fourcc: u32, modifier: u64) -> bool {
        if fourcc == 0 || modifier == DRM_FORMAT_MOD_INVALID {
            return false;
        }
        self.formats.entry(fourcc).or_default().insert(modifier)
    }

    /// True when this exact fourcc and modifier pair is listed.
    #[must_use]
    pub fn supports(&self, fourcc: u32, modifier: u64) -> bool {
        self.formats
            .get(&fourcc)
            .is_some_and(|modifiers| modifiers.contains(&modifier))
    }

    /// True when the fourcc is listed with any modifier.
    #[must_use]
    pub fn has_format(&self, fourcc: u32) -> bool {
        self.formats.contains_key(&fourcc)
    }

    /// The modifiers listed for one fourcc, ascending. Empty when the fourcc is absent.
    #[must_use]
    pub fn modifiers(&self, fourcc: u32) -> Vec<u64> {
        self.formats
            .get(&fourcc)
            .map(|modifiers| modifiers.iter().copied().collect())
            .unwrap_or_default()
    }

    /// Every listed fourcc, ascending.
    pub fn fourccs(&self) -> impl Iterator<Item = u32> + '_ {
        self.formats.keys().copied()
    }

    /// Total number of fourcc and modifier pairs.
    #[must_use]
    pub fn pair_count(&self) -> usize {
        self.formats.values().map(BTreeSet::len).sum()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.formats.is_empty()
    }

    /// The pairs both tables list. Multi-GPU scanout uses this: a buffer must be importable on
    /// every device that touches it.
    #[must_use]
    pub fn intersect(&self, other: &Self) -> Self {
        let mut formats = BTreeMap::new();
        for (fourcc, modifiers) in &self.formats {
            let Some(theirs) = other.formats.get(fourcc) else {
                continue;
            };
            // Both sets hold only valid pairs (`insert` is the only writer), so the shared set
            // needs no per-pair check and is stored in one step.
            let shared: BTreeSet<u64> = modifiers.intersection(theirs).copied().collect();
            if !shared.is_empty() {
                formats.insert(*fourcc, shared);
            }
        }
        Self { formats }
    }
}

/// Optional things a backend may or may not do.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Feature {
    /// Pixels can be read back to the CPU (needed for screencopy).
    Readback,
    /// A framebuffer can be blitted and scaled to another target (multi-output).
    Blit,
    /// Presentation timing feedback (`wp_presentation`) is available.
    PresentationFeedback,
    /// The backend can render on more than one device at once.
    MultiDevice,
}

impl Feature {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Readback => "readback",
            Self::Blit => "blit",
            Self::PresentationFeedback => "presentation-feedback",
            Self::MultiDevice => "multi-device",
        }
    }
}

/// A set of [`Feature`]s with no duplicates.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FeatureSet {
    features: BTreeSet<Feature>,
}

impl FeatureSet {
    #[must_use]
    pub fn contains(&self, feature: Feature) -> bool {
        self.features.contains(&feature)
    }

    pub fn iter(&self) -> impl Iterator<Item = Feature> + '_ {
        self.features.iter().copied()
    }
}

impl FromIterator<Feature> for FeatureSet {
    fn from_iter<I: IntoIterator<Item = Feature>>(iter: I) -> Self {
        Self {
            features: iter.into_iter().collect(),
        }
    }
}

/// Which dmabuf paths a backend can use.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExternalMemory {
    /// Client dmabufs can be imported and sampled.
    pub dmabuf_import: bool,
    /// Our own buffers can be exported as dmabufs (zero-copy screencopy).
    pub dmabuf_export: bool,
    /// Opaque memory fds are supported (`VK_KHR_external_memory_fd` class).
    pub opaque_fd: bool,
}

/// How a backend orders GPU work against buffer readiness. Variants are ordered weakest first,
/// so `>=` compares capability.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SyncSupport {
    /// No sync primitives: the compositor must wait on the GPU itself.
    #[default]
    None,
    /// The kernel's implicit fences only.
    Implicit,
    /// Explicit sync through `sync_file` fds.
    ExplicitSyncFd,
    /// Explicit sync through timeline syncobjs.
    ExplicitTimeline,
}

impl SyncSupport {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Implicit => "implicit",
            Self::ExplicitSyncFd => "explicit-sync-fd",
            Self::ExplicitTimeline => "explicit-timeline",
        }
    }
}

/// What kind of device a probe found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceKind {
    Discrete,
    Integrated,
    Virtual,
    /// A CPU rasterizer (llvmpipe, lavapipe, ...).
    Cpu,
    Other,
}

/// The device a backend renders on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
    /// The driver's renderer or device name, as reported.
    pub name: String,
    pub vendor_id: u32,
    pub device_id: u32,
    pub kind: DeviceKind,
}

impl DeviceInfo {
    /// True for a CPU rasterizer, by kind or by name.
    #[must_use]
    pub fn is_software(&self) -> bool {
        self.kind == DeviceKind::Cpu || is_software_name(&self.name)
    }
}

/// The probed capabilities of one backend.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackendCapabilities {
    pub kind: BackendKind,
    /// `None` only when no device was found. [`BackendCapabilities::validate`] rejects that for GPUs.
    pub device: Option<DeviceInfo>,
    /// Importable fourcc and modifier pairs.
    pub formats: FormatTable,
    pub features: FeatureSet,
    pub external_memory: ExternalMemory,
    pub sync: SyncSupport,
    /// Largest texture edge in pixels. `0` is invalid for a GPU.
    pub max_texture_side: u32,
}

impl BackendCapabilities {
    /// Capabilities of the software path: readback always, no dmabuf, no sync, no size limit.
    #[must_use]
    pub fn cpu() -> Self {
        Self {
            kind: BackendKind::Cpu,
            device: Some(DeviceInfo {
                name: "cpu".to_owned(),
                vendor_id: 0,
                device_id: 0,
                kind: DeviceKind::Cpu,
            }),
            formats: FormatTable::new(),
            features: FeatureSet::from_iter([Feature::Readback]),
            external_memory: ExternalMemory::default(),
            sync: SyncSupport::None,
            max_texture_side: u32::MAX,
        }
    }

    /// Rejects a GPU probe that has no device, names a software renderer, or reports no texture
    /// size. The CPU path is always valid.
    ///
    /// # Errors
    ///
    /// Returns the [`ProbeError`] that describes the first defect found.
    pub fn validate(&self) -> Result<(), ProbeError> {
        if self.kind == BackendKind::Cpu {
            return Ok(());
        }
        let Some(device) = &self.device else {
            return Err(ProbeError::NoDevice);
        };
        if device.is_software() {
            return Err(ProbeError::SoftwareRenderer {
                name: device.name.clone(),
            });
        }
        if self.max_texture_side == 0 {
            return Err(ProbeError::Driver {
                detail: "maximum texture side is zero".to_owned(),
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gpu(name: &str, kind: DeviceKind) -> DeviceInfo {
        DeviceInfo {
            name: name.to_owned(),
            vendor_id: 0x10de,
            device_id: 0x25a0,
            kind,
        }
    }

    fn gl_caps(device: Option<DeviceInfo>) -> BackendCapabilities {
        BackendCapabilities {
            kind: BackendKind::OpenGl,
            device,
            formats: FormatTable::new(),
            features: FeatureSet::default(),
            external_memory: ExternalMemory::default(),
            sync: SyncSupport::None,
            max_texture_side: 16384,
        }
    }

    #[test]
    fn insert_reports_only_new_valid_pairs() {
        let mut table = FormatTable::new();
        assert!(table.insert(0x3432_5258, DRM_FORMAT_MOD_LINEAR));
        assert!(!table.insert(0x3432_5258, DRM_FORMAT_MOD_LINEAR));
        assert!(table.insert(0x3432_5258, 0x0100_0000_0000_0001));
        assert_eq!(table.pair_count(), 2);
    }

    #[test]
    fn insert_refuses_zero_fourcc_and_invalid_modifier() {
        let mut table = FormatTable::new();
        assert!(!table.insert(0, DRM_FORMAT_MOD_LINEAR));
        assert!(!table.insert(0x3432_5258, DRM_FORMAT_MOD_INVALID));
        assert!(table.is_empty());
    }

    #[test]
    fn supports_checks_the_exact_pair() {
        let mut table = FormatTable::new();
        table.insert(0x3432_5258, 7);
        assert!(table.supports(0x3432_5258, 7));
        assert!(!table.supports(0x3432_5258, 8));
        assert!(!table.supports(0x3432_5242, 7));
        assert!(table.has_format(0x3432_5258));
        assert!(!table.has_format(0x3432_5242));
    }

    #[test]
    fn modifiers_are_sorted_and_deduplicated() {
        let mut table = FormatTable::new();
        table.insert(1, 9);
        table.insert(1, 3);
        table.insert(1, 9);
        assert_eq!(table.modifiers(1), vec![3, 9]);
        assert_eq!(table.modifiers(2), Vec::<u64>::new());
    }

    #[test]
    fn fourccs_iterate_ascending() {
        let mut table = FormatTable::new();
        table.insert(30, 0);
        table.insert(10, 0);
        table.insert(20, 0);
        let order: Vec<u32> = table.fourccs().collect();
        assert_eq!(order, vec![10, 20, 30]);
    }

    #[test]
    fn intersect_keeps_only_pairs_both_tables_list() {
        let mut a = FormatTable::new();
        a.insert(1, 0);
        a.insert(1, 5);
        a.insert(2, 0);
        let mut b = FormatTable::new();
        b.insert(1, 5);
        b.insert(2, 7);
        b.insert(3, 0);
        let both = a.intersect(&b);
        assert_eq!(both.pair_count(), 1);
        assert!(both.supports(1, 5));
        assert_eq!(a.intersect(&b), b.intersect(&a));
        assert!(a.intersect(&FormatTable::new()).is_empty());
    }

    #[test]
    fn feature_set_deduplicates_and_reports_membership() {
        let set = FeatureSet::from_iter([Feature::Readback, Feature::Readback, Feature::Blit]);
        assert!(set.contains(Feature::Readback));
        assert!(set.contains(Feature::Blit));
        assert!(!set.contains(Feature::MultiDevice));
        assert_eq!(set.iter().count(), 2);
        assert_eq!(
            Feature::PresentationFeedback.as_str(),
            "presentation-feedback"
        );
    }

    #[test]
    fn sync_support_orders_weakest_first() {
        assert!(SyncSupport::None < SyncSupport::Implicit);
        assert!(SyncSupport::Implicit < SyncSupport::ExplicitSyncFd);
        assert!(SyncSupport::ExplicitSyncFd < SyncSupport::ExplicitTimeline);
        assert_eq!(SyncSupport::default(), SyncSupport::None);
        assert_eq!(SyncSupport::ExplicitTimeline.as_str(), "explicit-timeline");
    }

    #[test]
    fn software_names_are_detected_case_insensitively() {
        assert!(is_software_name("llvmpipe (LLVM 19.1, 256 bits)"));
        assert!(is_software_name("Mesa Software Rasterizer"));
        assert!(is_software_name("SWRAST"));
        assert!(is_software_name("lavapipe"));
        assert!(is_software_name("softpipe"));
        assert!(!is_software_name("NVIDIA GeForce RTX 3050 Ti Laptop GPU"));
        assert!(!is_software_name("AMD Radeon Graphics (radeonsi)"));
    }

    #[test]
    fn cpu_device_kind_is_software_even_without_a_marker_name() {
        assert!(gpu("frobnicator", DeviceKind::Cpu).is_software());
        assert!(!gpu("frobnicator", DeviceKind::Discrete).is_software());
    }

    #[test]
    fn cpu_capabilities_always_validate() {
        let cpu = BackendCapabilities::cpu();
        assert_eq!(cpu.kind, BackendKind::Cpu);
        assert_eq!(cpu.validate(), Ok(()));
        assert!(cpu.features.contains(Feature::Readback));
        assert!(!cpu.external_memory.dmabuf_import);
    }

    #[test]
    fn gpu_without_device_is_no_device() {
        assert_eq!(gl_caps(None).validate(), Err(ProbeError::NoDevice));
    }

    #[test]
    fn gpu_on_software_device_is_rejected() {
        let caps = gl_caps(Some(gpu("llvmpipe (LLVM 19.1)", DeviceKind::Other)));
        assert_eq!(
            caps.validate(),
            Err(ProbeError::SoftwareRenderer {
                name: "llvmpipe (LLVM 19.1)".to_owned()
            })
        );
    }

    #[test]
    fn gpu_with_zero_texture_side_is_a_driver_error() {
        let mut caps = gl_caps(Some(gpu("Real GPU", DeviceKind::Discrete)));
        caps.max_texture_side = 0;
        assert!(matches!(caps.validate(), Err(ProbeError::Driver { .. })));
    }

    #[test]
    fn real_gpu_validates() {
        let caps = gl_caps(Some(gpu("Real GPU", DeviceKind::Discrete)));
        assert_eq!(caps.validate(), Ok(()));
    }
}
