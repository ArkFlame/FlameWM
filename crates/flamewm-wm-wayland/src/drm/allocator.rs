//! Allocator ownership for the offload split (S8). Pure decisions only: which card allocates the
//! scanout buffers, which card renders the frame, which format an output's cross-GPU copy uses, and
//! what a selection change means for the pool. No GBM, EGL or DRM handle is touched here, so every
//! rule is tested without hardware.
//!
//! Ownership rule (Anvil `udev.rs:806-857`): the output card's GBM is the only `GbmAllocator`. The
//! render card is named by `Offload { render }` and only ever imports and renders. A display-only
//! card therefore never needs an EGL context for frames; it only needs its scanout buffers.

#[cfg(any(feature = "multi-gpu", test))]
use smithay::backend::allocator::Fourcc;

use super::device::{GpuCaps, RenderGpuSelection};

/// Which card allocates scanout buffers and which card renders the frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct AllocatorPlan {
    /// `dev_t` of the card whose GBM allocates every scanout buffer. Always the output card.
    pub(crate) allocator: u64,
    /// `dev_t` of the card whose renderer produces the frame. Equals `allocator` for `Local`.
    pub(crate) render: u64,
}

impl AllocatorPlan {
    pub(crate) fn for_selection(selection: RenderGpuSelection) -> Self {
        match selection {
            RenderGpuSelection::Local { output } => Self {
                allocator: output,
                render: output,
            },
            RenderGpuSelection::Offload { render, output } => Self {
                allocator: output,
                render,
            },
        }
    }

    /// True when the allocator card cannot render (no render node, or a software rasterizer). Such a
    /// card drives panels only; frames must come from `render`. An unknown card is not display-only.
    pub(crate) fn display_only(self, caps: &[GpuCaps]) -> bool {
        caps.iter()
            .find(|caps| caps.dev_id == self.allocator)
            .is_some_and(|caps| !caps.render_node || caps.software)
    }
}

/// The format one output's scanout buffers were allocated with, and the card they live on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg(any(feature = "multi-gpu", test))]
pub(crate) struct OutputFormat {
    pub(crate) dev: u64,
    /// The rung format its `DrmCompositor` allocates with. `None` before the compositor exists.
    pub(crate) allocated: Option<Fourcc>,
}

/// Copy format for imports queued before any output is named. The pending queue has no output
/// identity, so the anchor is the first output on the allocator card that has allocated a format.
/// Frames still use each output's own format (see `OutputFormat`); the anchor only keys the shared
/// import cache, which is itself keyed by copy format.
#[cfg(any(feature = "multi-gpu", test))]
pub(crate) fn anchor_copy_format(outputs: &[OutputFormat], allocator: u64) -> Option<Fourcc> {
    outputs
        .iter()
        .find(|out| out.dev == allocator && out.allocated.is_some())
        .and_then(|out| out.allocated)
}

/// What a selection change does to the pool on resume or hotplug. Test-only until the pool rebuild
/// on resume or hotplug calls `migrate`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg(test)]
pub(crate) enum Migration {
    /// Same selection: the pool and its render nodes stay.
    Keep,
    /// A new offload pair: drop the old pool and take the render node again.
    Rebuild,
    /// The offload is gone: drop the pool; the output card renders alone.
    DropToLocal,
}

#[cfg(test)]
pub(crate) fn migrate(
    old: Option<RenderGpuSelection>,
    new: Option<RenderGpuSelection>,
) -> Migration {
    match (old, new) {
        (old, new) if old == new => Migration::Keep,
        (_, Some(RenderGpuSelection::Offload { .. })) => Migration::Rebuild,
        _ => Migration::DropToLocal,
    }
}

#[cfg(test)]
mod tests {
    use super::{AllocatorPlan, Migration, OutputFormat, anchor_copy_format, migrate};
    use crate::drm::device::{GpuCaps, RenderGpuSelection};
    use smithay::backend::allocator::Fourcc;

    fn caps(dev_id: u64, render_node: bool, software: bool) -> GpuCaps {
        GpuCaps {
            dev_id,
            render_node,
            software,
            ..GpuCaps::default()
        }
    }

    #[test]
    fn allocator_is_always_the_output_card() {
        let local = AllocatorPlan::for_selection(RenderGpuSelection::Local { output: 1 });
        assert_eq!((local.allocator, local.render), (1, 1));
        let offload = AllocatorPlan::for_selection(RenderGpuSelection::Offload {
            render: 2,
            output: 1,
        });
        assert_eq!((offload.allocator, offload.render), (1, 2));
    }

    #[test]
    fn display_only_only_when_the_output_card_cannot_render() {
        let plan = AllocatorPlan {
            allocator: 1,
            render: 2,
        };
        assert!(plan.display_only(&[caps(1, false, false), caps(2, true, false)]));
        assert!(
            plan.display_only(&[caps(1, true, true), caps(2, true, false)]),
            "software is no renderer"
        );
        assert!(!plan.display_only(&[caps(1, true, false), caps(2, true, false)]));
        assert!(
            !plan.display_only(&[]),
            "an unknown card is not claimed as display-only"
        );
    }

    #[test]
    fn anchor_is_the_first_allocated_output_on_the_allocator_card() {
        let outputs = [
            OutputFormat {
                dev: 2,
                allocated: Some(Fourcc::Xbgr8888),
            },
            OutputFormat {
                dev: 1,
                allocated: None,
            },
            OutputFormat {
                dev: 1,
                allocated: Some(Fourcc::Xrgb8888),
            },
            OutputFormat {
                dev: 1,
                allocated: Some(Fourcc::Argb8888),
            },
        ];
        assert_eq!(anchor_copy_format(&outputs, 1), Some(Fourcc::Xrgb8888));
        assert_eq!(anchor_copy_format(&outputs, 3), None);
        assert_eq!(anchor_copy_format(&[], 1), None);
    }

    #[test]
    fn migration_table() {
        let local = Some(RenderGpuSelection::Local { output: 1 });
        let offload = Some(RenderGpuSelection::Offload {
            render: 2,
            output: 1,
        });
        let other = Some(RenderGpuSelection::Offload {
            render: 3,
            output: 1,
        });
        assert_eq!(migrate(offload, offload), Migration::Keep);
        assert_eq!(migrate(None, None), Migration::Keep);
        assert_eq!(migrate(local, offload), Migration::Rebuild);
        assert_eq!(
            migrate(offload, other),
            Migration::Rebuild,
            "a new render node is taken again"
        );
        assert_eq!(migrate(offload, local), Migration::DropToLocal);
        assert_eq!(migrate(offload, None), Migration::DropToLocal);
    }
}
