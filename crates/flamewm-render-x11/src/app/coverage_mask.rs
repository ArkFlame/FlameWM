use flamewm_render_core::{PaintCommand, Rect};

/// Coverage-relevant projection of one paint command: exactly the fields
/// `native::coverage` reads, so equal projections produce equal shape spans.
#[derive(Clone, Copy, PartialEq)]
enum CoverageItem {
    Rect { rect: Rect, radius: f32 },
    Clip(Rect),
    PopClip,
}

impl CoverageItem {
    fn of(command: &PaintCommand) -> Option<Self> {
        match command {
            PaintCommand::FillRect {
                rect,
                color,
                radius,
            }
            | PaintCommand::StrokeRect {
                rect,
                color,
                radius,
                ..
            } => (color.a != 0).then_some(Self::Rect {
                rect: *rect,
                radius: *radius,
            }),
            PaintCommand::Image { rect, .. }
            | PaintCommand::ScrollbarTrack { rect, .. }
            | PaintCommand::ScrollbarThumb { rect, .. } => Some(Self::Rect {
                rect: *rect,
                radius: 0.0,
            }),
            PaintCommand::PushClip { rect } => Some(Self::Clip(*rect)),
            PaintCommand::PopClip => Some(Self::PopClip),
            PaintCommand::Text { .. }
            | PaintCommand::TextShadow { .. }
            | PaintCommand::NodeBackdrop { .. } => None,
        }
    }
}

/// Exact inputs of the last coverage-derived bounding mask. `build_coverage_scaled` reads only
/// the fields kept in `items`, so an equal projection means the spans are unchanged: a hover
/// that recolours a row skips coverage rasterization and the XShape request. `applied` ties the
/// entry to the hash latched by `shape_needs_apply`; any other shape writer resets that latch.
#[derive(Default)]
pub(crate) struct CoverageMaskCache {
    items: Vec<CoverageItem>,
    width: u32,
    height: u32,
    scale_bits: u32,
    applied: u64,
}

impl CoverageMaskCache {
    /// Whether `commands` at `width` x `height` x `scale` rasterize to the mask latched as
    /// `applied`.
    pub(crate) fn matches(
        &self,
        commands: &[PaintCommand],
        width: u32,
        height: u32,
        scale: f32,
        applied: Option<u64>,
    ) -> bool {
        if applied != Some(self.applied)
            || self.width != width
            || self.height != height
            || self.scale_bits != scale.to_bits()
        {
            return false;
        }
        let mut items = self.items.iter();
        for command in commands {
            let Some(item) = CoverageItem::of(command) else {
                continue;
            };
            if items.next() != Some(&item) {
                return false;
            }
        }
        items.next().is_none()
    }

    /// Records `commands` as the inputs of the spans latched as `applied`.
    pub(crate) fn store(
        &mut self,
        commands: &[PaintCommand],
        width: u32,
        height: u32,
        scale: f32,
        applied: u64,
    ) {
        self.width = width;
        self.height = height;
        self.scale_bits = scale.to_bits();
        self.applied = applied;
        self.items.clear();
        self.items
            .extend(commands.iter().filter_map(CoverageItem::of));
    }
}
