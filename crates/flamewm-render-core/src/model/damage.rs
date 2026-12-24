use super::*;
use crate::layout::LayoutResult;
use std::collections::BTreeMap;

/// Node-scoped mutation recorded by a `touch_*_node` setter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DirtyReason {
    /// Paint-only change (colour): the node box is unchanged, its pixels are not.
    Paint,
    /// Pure left/top/width/height override on an absolutely positioned node. Parent layout
    /// never measures or positions absolute children, so only this node's subtree moves.
    Geometry,
    /// Text content change. Layout is verified by box diff, not assumed.
    Text,
    /// Size change of a node that is not isolated (flow, content or a non-absolute parent).
    /// Nothing is excused: the node's own box diff is checked, and any sibling or ancestor
    /// box that moves without its own tracked entry resolves to `Full`.
    Layout,
}

/// Node-tracked mutations since the last incremental resolve. `full` latches any mutation
/// that carries no node identity (or is structural) and forces a full repaint.
#[derive(Clone, Debug, Default)]
pub(super) struct DirtyTracker {
    pub(super) full: bool,
    pub(super) nodes: BTreeMap<u32, DirtyReason>,
}

/// More dirty nodes than this is cheaper to repaint whole than to resolve region by region.
pub const DAMAGE_DIRTY_NODE_LIMIT: usize = 64;

/// Regions covering more than this fraction of the viewport are promoted to `Full`.
pub const DAMAGE_FULL_AREA_FRACTION: f32 = 0.5;

// Smart damage cost model. All thresholds below are HEURISTICS, not measured service levels: they
// are pixel-equivalent weights used to compare mutually exclusive repaint strategies on one frame.
// A clip or full-composition request costs a fixed number of pixel-equivalents besides the pixels it
// actually touches; those weights are deliberately small compared with a viewport, so many tiny
// rectangles are cheaper to keep separate and hundreds of overlapping ones are cheaper to merge.
// They are documented together so a future profiling run can replace them as one calibrated set.
/// Heuristic fixed cost of one clipped clear/blit/replay/copy request, in pixel-equivalents.
pub const DAMAGE_CLIP_OVERHEAD_PX: u64 = 128;
/// Heuristic fixed cost of a full clear plus composition, in pixel-equivalents.
pub const DAMAGE_FULL_OVERHEAD_PX: u64 = 2_048;
/// Heuristic largest single damage rect that can be treated as a cursor-only update.
pub const DAMAGE_CURSOR_MAX_AREA_PX: u64 = 32 * 32;
/// Heuristic command-count bound for a scene cheap enough to leave untouched on a cursor frame.
pub const DAMAGE_CURSOR_DRAW_COST_LIMIT: u64 = 8;
/// Heuristic rect count below which disjoint regions stay separate without batching.
pub const DAMAGE_SPARSE_RECT_LIMIT: usize = 32;
/// Heuristic rect count at which an overlapping cluster is worth merging into one clip.
pub const DAMAGE_MERGE_RECT_LIMIT: usize = 256;
/// Heuristic coverage at which a merged cluster is committed to one clip.
pub const DAMAGE_MERGE_AREA_FRACTION: f32 = 0.6;
/// Heuristic duplicate-coverage fraction that makes a cluster overlap-heavy.
pub const DAMAGE_OVERLAP_FRACTION: f32 = 0.5;
/// Heuristic fraction of a merged bound that is empty gap; above it, merging repaints more empty
/// space than damage, so disjoint rects are batched instead of merged.
pub const DAMAGE_MERGE_GAP_FRACTION: f32 = 0.25;
/// Heuristic backbuffer age (frames since a full paint) beyond which region reuse is unsafe.
pub const DAMAGE_BUFFER_AGE_LIMIT: u32 = 3;

/// Freshness of the surface the incremental frame would paint on top of. `Invalid` and `Unknown`
/// are deliberately distinct: both fall back to `Full`, but only `Unknown` marks missing evidence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DamageBuffer {
    Valid { age_frames: u32 },
    Invalid,
    Unknown,
}

impl DamageBuffer {
    #[must_use]
    pub const fn fresh() -> Self {
        Self::Valid { age_frames: 0 }
    }

    #[must_use]
    pub fn aged(age_frames: u32) -> Self {
        Self::Valid { age_frames }
    }
}

/// Measurable outcome of the damage decision. `PreciseRegions` keeps the caller's disjoint rects,
/// `Batched` paints them in one pass, and `MergedRegion` carries the outward bound of all damage.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DamageStrategy {
    NoRender,
    CursorOnly(Rect),
    PreciseRegions,
    Batched,
    MergedRegion(Rect),
    Full,
}

/// Metrics measured from the damage rects of one frame. `overlap_px` is the excess of the rect
/// area sum over their outward bound: a zero value means the rects are disjoint (or leave gaps), a
/// large value means the same pixels are covered many times.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DamageCostMetrics {
    pub rect_count: usize,
    pub total_area_px: u64,
    pub merged_rect: Rect,
    pub merged_area_px: u64,
    pub overlap_px: u64,
    pub output_area_px: u64,
}

impl DamageCostMetrics {
    /// Measures already clipped, whole-pixel rects. Callers must clip before measuring so the
    /// comparison never counts damage outside the output; non-positive and non-finite rects are
    /// ignored rather than widening the bound.
    #[must_use]
    pub fn measure(rects: &[Rect], output_area: u64) -> Self {
        let mut metrics = Self {
            output_area_px: output_area,
            ..Self::default()
        };
        let mut total = 0.0f64;
        let (mut x0, mut y0) = (f64::INFINITY, f64::INFINITY);
        let (mut x1, mut y1) = (f64::NEG_INFINITY, f64::NEG_INFINITY);
        for rect in rects {
            if !rect.x.is_finite()
                || !rect.y.is_finite()
                || !rect.width.is_finite()
                || !rect.height.is_finite()
                || rect.width <= 0.0
                || rect.height <= 0.0
            {
                continue;
            }
            let (rx0, ry0) = (f64::from(rect.x), f64::from(rect.y));
            let (rx1, ry1) = (rx0 + f64::from(rect.width), ry0 + f64::from(rect.height));
            total += (rx1 - rx0) * (ry1 - ry0);
            x0 = x0.min(rx0);
            y0 = y0.min(ry0);
            x1 = x1.max(rx1);
            y1 = y1.max(ry1);
            metrics.rect_count += 1;
        }
        let saturate = |value: f64| {
            if value >= u64::MAX as f64 {
                u64::MAX
            } else {
                value.max(0.0) as u64
            }
        };
        metrics.total_area_px = saturate(total);
        if metrics.rect_count > 0 {
            // The bound is rounded outward once, so it never excludes a touched pixel.
            let bound = Rect {
                x: x0.floor() as f32,
                y: y0.floor() as f32,
                width: (x1.ceil() - x0.floor()) as f32,
                height: (y1.ceil() - y0.floor()) as f32,
            };
            metrics.merged_rect = bound;
            metrics.merged_area_px = saturate(f64::from(bound.width) * f64::from(bound.height));
            metrics.overlap_px = metrics.total_area_px.saturating_sub(metrics.merged_area_px);
        }
        metrics
    }

    #[must_use]
    pub fn total_fraction(self) -> f32 {
        if self.output_area_px == 0 {
            return 0.0;
        }
        self.total_area_px as f32 / self.output_area_px as f32
    }

    #[must_use]
    pub fn overlap_fraction(self) -> f32 {
        if self.total_area_px == 0 {
            return 0.0;
        }
        self.overlap_px as f32 / self.total_area_px as f32
    }
}

/// Estimated work of each strategy in pixel-equivalents: touched pixels plus fixed per-request
/// cost, with command replay charged once per paint pass.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DamageCostEstimate {
    pub precise_px: u64,
    pub batched_px: u64,
    pub merged_px: u64,
    pub full_px: u64,
}

#[must_use]
fn saturating_cost(value: u128) -> u64 {
    value.min(u128::from(u64::MAX)) as u64
}

/// Estimates all four repaint alternatives from measured metrics. Pure and allocation-free so it
/// can be called on every redraw without becoming the cost it is trying to avoid.
#[must_use]
pub fn estimate_damage_cost(metrics: DamageCostMetrics, draw_cost: u64) -> DamageCostEstimate {
    let count = metrics.rect_count as u128;
    let clip = u128::from(DAMAGE_CLIP_OVERHEAD_PX);
    let draw = u128::from(draw_cost);
    let total = u128::from(metrics.total_area_px);
    let merged = u128::from(metrics.merged_area_px);
    let full = u128::from(metrics.output_area_px) + u128::from(DAMAGE_FULL_OVERHEAD_PX);
    DamageCostEstimate {
        precise_px: saturating_cost(total + count * (clip + draw)),
        // A batch shares validation, clear colour, clip reset and flush, but every clipped rect
        // still pays its own clear/copy and the command list is replayed once for the batch.
        batched_px: saturating_cost(total + count * clip + draw),
        merged_px: saturating_cost(merged + clip + draw),
        full_px: saturating_cost(full + draw),
    }
}

/// Inputs to [`choose_damage_strategy`]. `rects` are clipped, whole-pixel surface rects;
/// `estimated_draw_cost` is the caller's command-count or timed-draw proxy; `cursor_only` is true
/// only when pointer motion was the sole cause of the frame; `final_frame` forces a full frame so
/// the last presented pixels can never be a skipped or partial incremental update.
#[derive(Clone, Copy, Debug)]
pub struct DamageCostInput<'a> {
    pub rects: &'a [Rect],
    pub output_area: u64,
    pub buffer: DamageBuffer,
    pub estimated_draw_cost: u64,
    pub cursor_only: bool,
    pub final_frame: bool,
}

/// Chooses one repaint strategy for a frame from the measurable inputs above. Unknown, invalid or
/// too-old backbuffers always choose `Full`: an incremental paint over an unknown base can lose
/// damage. Otherwise the cheapest of precise, batched, merged and full repaints wins, with a
/// dedicated no-render result for empty damage and a cursor-only result for a tiny, isolated,
/// cheap frame. Thresholds are the documented heuristics at the top of this module.
#[must_use]
pub fn choose_damage_strategy(input: DamageCostInput<'_>) -> DamageStrategy {
    if input.final_frame {
        return DamageStrategy::Full;
    }
    let age = match input.buffer {
        DamageBuffer::Valid { age_frames } if age_frames <= DAMAGE_BUFFER_AGE_LIMIT => age_frames,
        DamageBuffer::Valid { .. } | DamageBuffer::Invalid | DamageBuffer::Unknown => {
            return DamageStrategy::Full;
        }
    };
    let metrics = DamageCostMetrics::measure(input.rects, input.output_area);
    if metrics.rect_count == 0 || metrics.total_area_px == 0 || metrics.output_area_px == 0 {
        return DamageStrategy::NoRender;
    }
    if input.cursor_only
        && metrics.rect_count == 1
        && metrics.total_area_px <= DAMAGE_CURSOR_MAX_AREA_PX
        && input.estimated_draw_cost <= DAMAGE_CURSOR_DRAW_COST_LIMIT
        && age <= 1
    {
        let rect = input
            .rects
            .iter()
            .copied()
            .find(|rect| rect.width > 0.0 && rect.height > 0.0)
            .unwrap_or(metrics.merged_rect);
        return DamageStrategy::CursorOnly(rect);
    }
    let costs = estimate_damage_cost(metrics, input.estimated_draw_cost);
    // Both fractions are divisions; compute them once for the three rules below.
    let overlap_fraction = metrics.overlap_fraction();
    let total_fraction = metrics.total_fraction();
    // Many overlapping rects covering most of the output pay the clip and replay cost hundreds of
    // times; one outward bound covers every pixel they touch.
    if metrics.rect_count >= DAMAGE_MERGE_RECT_LIMIT
        && overlap_fraction >= DAMAGE_OVERLAP_FRACTION
        && total_fraction >= DAMAGE_MERGE_AREA_FRACTION
    {
        return DamageStrategy::MergedRegion(coalesced_bound(input.rects, metrics.merged_rect));
    }
    // Sparse few-rect damage stays precise even when its bound is large: two opposite-corner
    // changes must not repaint the space between them.
    if metrics.rect_count <= DAMAGE_SPARSE_RECT_LIMIT
        && overlap_fraction <= DAMAGE_OVERLAP_FRACTION
        && total_fraction <= DAMAGE_FULL_AREA_FRACTION
    {
        return DamageStrategy::PreciseRegions;
    }
    // A long thin bound over many separated rects is cheap in pixels but mostly empty space.
    // Its cost-model merged estimate therefore wins incorrectly: batch the clips instead, so
    // command replay is shared without filling the gaps. Overlap-heavy clusters still merge.
    let gap_fraction = if metrics.merged_area_px == 0 {
        0.0
    } else {
        metrics.merged_area_px.saturating_sub(metrics.total_area_px) as f32
            / metrics.merged_area_px as f32
    };
    if overlap_fraction <= DAMAGE_OVERLAP_FRACTION
        && total_fraction <= DAMAGE_FULL_AREA_FRACTION
        && gap_fraction >= DAMAGE_MERGE_GAP_FRACTION
    {
        return DamageStrategy::Batched;
    }
    let mut best = DamageStrategy::PreciseRegions;
    let mut best_cost = costs.precise_px;
    if costs.batched_px < best_cost {
        best = DamageStrategy::Batched;
        best_cost = costs.batched_px;
    }
    if costs.merged_px < best_cost {
        best = DamageStrategy::MergedRegion(coalesced_bound(input.rects, metrics.merged_rect));
        best_cost = costs.merged_px;
    }
    if costs.full_px < best_cost {
        best = DamageStrategy::Full;
    }
    best
}

/// Clean-room orientation mapping for damage boxes. Only the eight axis-aligned orientations are
/// representable, so four transformed corners always describe the exact outward bound.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DamageOrientation {
    #[default]
    Identity,
    Rotate90,
    Rotate180,
    Rotate270,
    FlipX,
    FlipY,
    Transpose,
    AntiTranspose,
}

/// Logical-to-surface mapping applied to damage boxes before clipping. Clean-room reimplementation
/// of the idea used by compositor damage matrices: smear outward, transform all four corners,
/// scale and translate with fractional factors, then round outward so no touched pixel is lost.
/// An identity transform keeps the exact legacy `pixel_rect` rounding path.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DamageTransform {
    pub orientation: DamageOrientation,
    pub scale_x: f32,
    pub scale_y: f32,
    pub offset_x: f32,
    pub offset_y: f32,
    /// Extra outward expansion in surface units after scaling (upscale safety margin).
    pub smear: f32,
}

impl Default for DamageTransform {
    fn default() -> Self {
        Self::identity()
    }
}

impl DamageTransform {
    #[must_use]
    pub const fn identity() -> Self {
        Self {
            orientation: DamageOrientation::Identity,
            scale_x: 1.0,
            scale_y: 1.0,
            offset_x: 0.0,
            offset_y: 0.0,
            smear: 0.0,
        }
    }

    #[must_use]
    pub fn scaled(scale_x: f32, scale_y: f32) -> Self {
        Self {
            scale_x,
            scale_y,
            ..Self::identity()
        }
    }

    #[must_use]
    pub const fn with_orientation(mut self, orientation: DamageOrientation) -> Self {
        self.orientation = orientation;
        self
    }

    #[must_use]
    pub const fn translated(mut self, offset_x: f32, offset_y: f32) -> Self {
        self.offset_x = offset_x;
        self.offset_y = offset_y;
        self
    }

    #[must_use]
    pub const fn smeared(mut self, smear: f32) -> Self {
        self.smear = smear;
        self
    }

    /// Non-finite factors or a non-positive scale cannot bound pixels; the caller must fall back.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        [
            self.scale_x,
            self.scale_y,
            self.offset_x,
            self.offset_y,
            self.smear,
        ]
        .iter()
        .all(|value| value.is_finite())
            && self.scale_x > 0.0
            && self.scale_y > 0.0
            && self.smear >= 0.0
    }

    fn map_point(self, x: f32, y: f32) -> (f64, f64) {
        let (x, y) = (f64::from(x), f64::from(y));
        let (u, v) = match self.orientation {
            DamageOrientation::Identity => (x, y),
            DamageOrientation::Rotate90 => (-y, x),
            DamageOrientation::Rotate180 => (-x, -y),
            DamageOrientation::Rotate270 => (y, -x),
            DamageOrientation::FlipX => (-x, y),
            DamageOrientation::FlipY => (x, -y),
            DamageOrientation::Transpose => (y, x),
            DamageOrientation::AntiTranspose => (-y, -x),
        };
        (
            u * f64::from(self.scale_x) + f64::from(self.offset_x),
            v * f64::from(self.scale_y) + f64::from(self.offset_y),
        )
    }

    /// Maps a rect to an outward-rounded, finite surface rect. `None` means empty or invalid.
    #[must_use]
    pub fn map_rect(self, rect: Rect) -> Option<Rect> {
        if !self.is_valid() {
            return None;
        }
        let corners = [
            (rect.x, rect.y),
            (rect.x + rect.width, rect.y),
            (rect.x, rect.y + rect.height),
            (rect.x + rect.width, rect.y + rect.height),
        ];
        let mut min_x = f64::INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        for (x, y) in corners {
            let (mapped_x, mapped_y) = self.map_point(x, y);
            if !mapped_x.is_finite() || !mapped_y.is_finite() {
                return None;
            }
            min_x = min_x.min(mapped_x);
            min_y = min_y.min(mapped_y);
            max_x = max_x.max(mapped_x);
            max_y = max_y.max(mapped_y);
        }
        let smear = f64::from(self.smear);
        let (x0, y0) = ((min_x - smear).floor(), (min_y - smear).floor());
        let (x1, y1) = ((max_x + smear).ceil(), (max_y + smear).ceil());
        if !(x1 > x0 && y1 > y0) {
            return None;
        }
        let clamp = |value: f64| value.clamp(f64::from(f32::MIN), f64::from(f32::MAX));
        Some(Rect {
            x: clamp(x0) as f32,
            y: clamp(y0) as f32,
            width: clamp(x1 - x0) as f32,
            height: clamp(y1 - y0) as f32,
        })
    }
}

/// Outward paint extent beyond a node box that its own style can paint (whole pixels).
/// Covers borders and text shadows. Node backdrops sample everything beneath them, so
/// their presence disables incremental damage entirely (see `resolve_node_damage`).
#[must_use]
pub fn paint_halo(style: &Style) -> f32 {
    let mut halo = 0.0f32;
    if style.border_width > 0.0 {
        halo = halo.max(style.border_width.ceil() + 1.0);
    }
    if let Some(shadow) = style.text_shadow {
        let reach =
            shadow.offset_x.abs().max(shadow.offset_y.abs()) + 2.0 * shadow.blur_radius.max(0.0);
        halo = halo.max(reach.ceil() + 1.0);
    }
    halo
}

/// Inflates `rect` by `halo`, rounds outward to whole pixels and clips to `viewport`.
fn pixel_rect(rect: Rect, halo: f32, viewport: Rect) -> Option<Rect> {
    let vx1 = viewport.x + viewport.width;
    let vy1 = viewport.y + viewport.height;
    let x0 = (rect.x - halo).floor().max(viewport.x);
    let y0 = (rect.y - halo).floor().max(viewport.y);
    let x1 = (rect.x + rect.width + halo).ceil().min(vx1);
    let y1 = (rect.y + rect.height + halo).ceil().min(vy1);
    (x1 > x0 && y1 > y0).then_some(Rect {
        x: x0,
        y: y0,
        width: x1 - x0,
        height: y1 - y0,
    })
}

/// Transformed counterpart of [`pixel_rect`]. The identity path keeps its exact rounding; other
/// transforms map the four halo-inflated corners first, round outward once, then clip.
fn pixel_rect_transformed(
    rect: Rect,
    halo: f32,
    viewport: Rect,
    transform: DamageTransform,
) -> Option<Rect> {
    if transform == DamageTransform::identity() {
        return pixel_rect(rect, halo, viewport);
    }
    let inflated = Rect {
        x: rect.x - halo,
        y: rect.y - halo,
        width: rect.width + 2.0 * halo,
        height: rect.height + 2.0 * halo,
    };
    let mapped = transform.map_rect(inflated)?;
    let vx1 = viewport.x + viewport.width;
    let vy1 = viewport.y + viewport.height;
    let x0 = mapped.x.max(viewport.x);
    let y0 = mapped.y.max(viewport.y);
    let x1 = (mapped.x + mapped.width).min(vx1);
    let y1 = (mapped.y + mapped.height).min(vy1);
    (x1 > x0 && y1 > y0).then_some(Rect {
        x: x0,
        y: y0,
        width: x1 - x0,
        height: y1 - y0,
    })
}

/// Whether a tracked box change above `index` explains its move. Every moved box still damages
/// its own old and new rects, so this only decides whether an untracked move is a `Full` cause.
/// Siblings and other unrelated boxes are never excused.
fn has_geometry_ancestor(
    document: &RuntimeDocument,
    mut index: u32,
    dirty: &BTreeMap<u32, DirtyReason>,
) -> bool {
    while let Some(parent) = document.document.nodes[index as usize].parent {
        if matches!(
            dirty.get(&parent),
            Some(DirtyReason::Geometry | DirtyReason::Layout)
        ) {
            return true;
        }
        index = parent;
    }
    false
}

/// Whether an untracked move of in-flow `node` is explained by a changed earlier sibling. The
/// parent's box must be unchanged, so the only way the node's flow position can shift is through
/// the sizes of the siblings before it. Those siblings are tracked or moved, and every moved box
/// damages its own old and new rects, so the region stays exact. Absolute nodes never qualify:
/// they do not depend on siblings. A moved parent (for example an auto-sized wrapper) gives `Full`.
fn explained_by_flow_sibling(
    document: &RuntimeDocument,
    node: u32,
    interaction: InteractionState,
    old: &LayoutResult,
    new: &LayoutResult,
    dirty: &BTreeMap<u32, DirtyReason>,
) -> bool {
    let nodes = &document.document.nodes;
    let Some(parent) = nodes[node as usize].parent else {
        return false;
    };
    let p = parent as usize;
    if old.boxes[p] != new.boxes[p] || old.contents[p] != new.contents[p] {
        return false;
    }
    if document.runtime_style_cow(node, interaction).position == Position::Absolute {
        return false;
    }
    let changed = |sibling: u32| {
        let i = sibling as usize;
        dirty.contains_key(&sibling)
            || old.boxes[i] != new.boxes[i]
            || old.contents[i] != new.contents[i]
    };
    let mut child = nodes[p].first_child;
    while let Some(current) = child {
        if current == node {
            return false;
        }
        if changed(current) {
            return true;
        }
        child = nodes[current as usize].next_sibling;
    }
    false
}

/// Jay-derived banded coalescing of damage rects. Rects are grouped into horizontal bands and a
/// band is folded into the previous one only when both have the same count, identical x-extents in
/// order, and the previous band ends exactly where this one starts. The union of the rects is then
/// unchanged, so no touched pixel is lost and no untouched pixel is painted (alpha-safe). Rects
/// that merely overlap or touch in x are left separate: a bounding rect would paint empty space.
#[must_use]
pub fn coalesce_bands(rects: &[Rect]) -> Vec<Rect> {
    // Every input rect can survive the filter, so reserve them all: one allocation for the
    // band sort instead of geometric regrowth.
    let mut sorted: Vec<Rect> = Vec::with_capacity(rects.len());
    sorted.extend(rects.iter().copied().filter(|rect| {
        rect.x.is_finite()
            && rect.y.is_finite()
            && rect.width.is_finite()
            && rect.height.is_finite()
            && rect.width > 0.0
            && rect.height > 0.0
    }));
    // Four keys determine all rect fields, so distinct rects never compare Equal.
    sorted.sort_unstable_by(|a, b| {
        a.y.total_cmp(&b.y)
            .then(a.x.total_cmp(&b.x))
            .then((a.y + a.height).total_cmp(&(b.y + b.height)))
            .then(a.width.total_cmp(&b.width))
    });
    // Compact in place: merges write [prev_start..len), and len <= i, so they always precede the
    // band still being read at [i..end). Non-merges use copy_within, which handles overlap.
    let (mut len, mut prev_start, mut prev_y2) = (0usize, 0usize, f32::NEG_INFINITY);
    let mut i = 0;
    while i < sorted.len() {
        let (y1, y2) = (sorted[i].y, sorted[i].y + sorted[i].height);
        let mut end = i + 1;
        while end < sorted.len() && sorted[end].y == y1 && sorted[end].y + sorted[end].height == y2
        {
            end += 1;
        }
        if prev_y2 == y1
            && len - prev_start == end - i
            && (prev_start..len)
                .zip(i..end)
                .all(|(a, b)| sorted[a].x == sorted[b].x && sorted[a].width == sorted[b].width)
        {
            for rect in &mut sorted[prev_start..len] {
                rect.height = y2 - rect.y;
            }
        } else {
            if len != i {
                sorted.copy_within(i..end, len);
            }
            prev_start = len;
            len += end - i;
        }
        prev_y2 = y2;
        i = end;
    }
    sorted.truncate(len);
    sorted
}

/// Exact band-collapsed rect for the merged strategy when all damage is one rectangle; otherwise
/// the measured outward bound. Both cover every input pixel, so the choice cannot lose damage.
fn coalesced_bound(rects: &[Rect], measured: Rect) -> Rect {
    // One rectangle only when every rect shares x/width and the y-intervals tile a span with no
    // gap or overlap; check that without sorting or allocating, and keep the measured bound else.
    let (mut first, mut min_y, mut max_y2, mut span) =
        (None, f32::INFINITY, f32::NEG_INFINITY, 0.0f64);
    for &rect in rects {
        if !rect.x.is_finite()
            || !rect.y.is_finite()
            || !rect.width.is_finite()
            || !rect.height.is_finite()
            || rect.width <= 0.0
            || rect.height <= 0.0
        {
            continue;
        }
        if first.is_some_and(|f: Rect| f.x != rect.x || f.width != rect.width) {
            return measured;
        }
        first = Some(rect);
        min_y = min_y.min(rect.y);
        max_y2 = max_y2.max(rect.y + rect.height);
        span += f64::from(rect.height);
    }
    match first {
        Some(f) if span == f64::from(max_y2 - min_y) => Rect {
            x: f.x,
            y: min_y,
            width: f.width,
            height: max_y2 - min_y,
        },
        _ => measured,
    }
}

/// Resolves node-tracked mutations into surface damage.
///
/// Every node whose old or new box (or content extent) differs is damaged at both places.
/// Any box that moved without a tracked mutation explaining it, a z-order change, or a
/// node-backdrop in the document yields `Full`. Pixels inside the viewport only.
fn resolve_node_damage(
    document: &RuntimeDocument,
    dirty: &BTreeMap<u32, DirtyReason>,
    old: &LayoutResult,
    new: &LayoutResult,
    interaction: InteractionState,
    viewport: Rect,
    transform: DamageTransform,
) -> SurfaceDamage {
    let count = document.document.nodes.len();
    if [
        old.boxes.len(),
        old.contents.len(),
        new.boxes.len(),
        new.contents.len(),
    ]
    .iter()
    .any(|&len| len != count)
        || old.z_order != new.z_order
        || !document.node_backdrops.is_empty()
    {
        return SurfaceDamage::Full;
    }
    let mut regions = Vec::new();
    for (index, (old_box, new_box)) in old.boxes.iter().zip(&new.boxes).enumerate() {
        let node = index as u32;
        let tracked = dirty.get(&node);
        let moved = old_box != new_box || old.contents[index] != new.contents[index];
        if !moved && tracked.is_none() {
            continue;
        }
        if moved
            && tracked.is_none()
            && !has_geometry_ancestor(document, node, dirty)
            && !explained_by_flow_sibling(document, node, interaction, old, new, dirty)
        {
            return SurfaceDamage::Full;
        }
        let halo = paint_halo(&document.runtime_style_cow(node, interaction));
        let old_rect = old_box.rect;
        let new_rect = new_box.rect;
        for rect in [Some(old_rect), (new_rect != old_rect).then_some(new_rect)]
            .into_iter()
            .flatten()
        {
            if let Some(region) = pixel_rect_transformed(rect, halo, viewport, transform) {
                regions.push(region);
            }
        }
    }
    if regions.is_empty() {
        return SurfaceDamage::None;
    }
    let viewport_area = viewport.width.max(0.0) * viewport.height.max(0.0);
    // Feed the existing region merge coverage-preserving bands: the input Vec is shorter before
    // `DamageRegions::new` scans it, and the exact-x rule forbids painting untouched gaps.
    let bands = coalesce_bands(&regions);
    let Some(set) = DamageRegions::new(&bands) else {
        // Too many disjoint boxes to track: one bounding rect, still clipped and bounded.
        let bound = regions.iter().copied().fold(regions[0], union_two);
        return if bound.width * bound.height > viewport_area * DAMAGE_FULL_AREA_FRACTION {
            SurfaceDamage::Full
        } else {
            SurfaceDamage::Region(bound)
        };
    };
    // Disjoint coverage, not bounding-box coverage, decides the Full promotion: two small
    // opposite-corner edits no longer repaint the whole viewport between them.
    if set.total_area() > viewport_area * DAMAGE_FULL_AREA_FRACTION {
        return SurfaceDamage::Full;
    }
    let parts = set.as_slice();
    if parts.len() == 1 {
        SurfaceDamage::Region(parts[0])
    } else {
        SurfaceDamage::Regions(set)
    }
}

fn union_two(a: Rect, b: Rect) -> Rect {
    let x0 = a.x.min(b.x);
    let y0 = a.y.min(b.y);
    let x1 = (a.x + a.width).max(b.x + b.width);
    let y1 = (a.y + a.height).max(b.y + b.height);
    Rect {
        x: x0,
        y: y0,
        width: x1 - x0,
        height: y1 - y0,
    }
}

impl RuntimeDocument {
    /// Node-scoped mutation. `layout` says whether the layout revision must advance.
    pub(super) fn touch_node(&mut self, index: u32, reason: DirtyReason, layout: bool) {
        self.revision = self.revision.wrapping_add(1);
        if layout {
            self.layout_revision = self.layout_revision.wrapping_add(1);
            *self.layout_patch.get_mut() = None;
        } else if reason == DirtyReason::Geometry {
            // Isolated geometry: patchable in place, see `RuntimeDocument::patch_layout`.
            if let Some(nodes) = self.layout_patch.get_mut().as_mut() {
                nodes.insert(index);
            }
        }
        self.pending_damage = self.pending_damage.merge(SurfaceDamage::Full);
        self.dirty.nodes.insert(index, reason);
    }

    /// Whether a pure geometry override on `index` leaves its parent's layout untouched.
    /// Only absolutely positioned non-root nodes qualify; hover/active styles must not
    /// change position either. Focus styles follow the same rule.
    pub(super) fn geometry_is_isolated(&self, index: u32) -> bool {
        let node = &self.document.nodes[index as usize];
        node.parent.is_some()
            && node.style.position == Position::Absolute
            && node
                .hover_style
                .as_ref()
                .is_none_or(|style| style.position == Position::Absolute)
            && node
                .active_style
                .as_ref()
                .is_none_or(|style| style.position == Position::Absolute)
            && node
                .focus_style
                .as_ref()
                .is_none_or(|style| style.position == Position::Absolute)
    }

    /// The isolated absolute element whose boxes a text, visibility or font change of `index`
    /// can move: `index` itself, or the parent of a text node, when that element is isolated
    /// (see [`Self::geometry_is_isolated`]) and holds nothing but text. Such a change resizes
    /// that element's own subtree only; absolute children never size or move their parent.
    fn isolated_box_owner(&self, index: u32) -> Option<u32> {
        let node = &self.document.nodes[index as usize];
        let owner = if node.kind == NodeKind::Text {
            node.parent?
        } else {
            index
        };
        let element = &self.document.nodes[owner as usize];
        if element.kind != NodeKind::Element || !self.geometry_is_isolated(owner) {
            return None;
        }
        let mut child = element.first_child;
        while let Some(current) = child {
            let node = &self.document.nodes[current as usize];
            if node.kind != NodeKind::Text {
                return None;
            }
            child = node.next_sibling;
        }
        Some(owner)
    }

    /// Paint-only change of a node's inherited text colour. A text-only isolated element repaints inside
    /// its own box, so the damage is that node alone; any other shape keeps the whole-surface repaint.
    pub(super) fn touch_text_paint(&mut self, index: u32) {
        if self.isolated_box_owner(index) == Some(index) {
            self.touch_node(index, DirtyReason::Paint, false);
        } else {
            self.touch_paint();
        }
    }

    /// Paint-only change that reaches `index` and every descendant (group opacity, corner clip).
    /// Boxes do not move, so each node of the subtree is damaged in place with `Paint`; the layout
    /// revision and memo stay valid. A subtree past `DAMAGE_DIRTY_NODE_LIMIT` takes the full path.
    pub(super) fn touch_subtree_paint(&mut self, index: u32) {
        let fits = {
            let nodes = &self.document.nodes;
            let dirty = &mut self.dirty.nodes;
            let mut visited = 0usize;
            let mut current = index;
            'walk: loop {
                visited += 1;
                if visited > DAMAGE_DIRTY_NODE_LIMIT {
                    break 'walk false;
                }
                // Keep a stronger reason already recorded for this node (Geometry/Layout).
                dirty.entry(current).or_insert(DirtyReason::Paint);
                if let Some(child) = nodes[current as usize].first_child {
                    current = child;
                    continue;
                }
                // Pre-order walk without a stack: climb until a next sibling exists.
                loop {
                    if current == index {
                        break 'walk true;
                    }
                    if let Some(next) = nodes[current as usize].next_sibling {
                        current = next;
                        break;
                    }
                    match nodes[current as usize].parent {
                        Some(parent) => current = parent,
                        None => break 'walk false,
                    }
                }
            }
        };
        if !fits {
            self.touch();
            return;
        }
        self.revision = self.revision.wrapping_add(1);
        self.pending_damage = self.pending_damage.merge(SurfaceDamage::Full);
    }

    /// Records a layout-affecting change of `index` as a patch of its isolated box owner instead
    /// of a full layout invalidation. Returns false, recording nothing, when the change is not
    /// provably local or a full compute is already pending; the caller then invalidates layout.
    pub(super) fn touch_isolated_box(&mut self, index: u32, reason: DirtyReason) -> bool {
        let Some(owner) = self.isolated_box_owner(index) else {
            return false;
        };
        let Some(nodes) = self.layout_patch.get_mut().as_mut() else {
            return false;
        };
        nodes.insert(owner);
        self.revision = self.revision.wrapping_add(1);
        self.geometry_revision = self.geometry_revision.wrapping_add(1);
        self.pending_damage = self.pending_damage.merge(SurfaceDamage::Full);
        self.dirty.nodes.insert(index, reason);
        true
    }

    /// Records a size change of a non-isolated node as tracked damage instead of latching
    /// `dirty.full`. A text-only isolated owner is patched in place when provable; otherwise the
    /// layout is recomputed and `resolve_node_damage` checks every moved box against this entry.
    pub(super) fn touch_layout_node(&mut self, index: u32) {
        if !self.touch_isolated_box(index, DirtyReason::Layout) {
            self.touch_node(index, DirtyReason::Layout, true);
        }
    }

    /// Resolves the mutations since the previous call into surface damage and clears them.
    ///
    /// `old` must be the layout that was last painted; `new` the layout for the current
    /// revision. Anything not provably local returns `SurfaceDamage::Full`.
    pub fn take_incremental_damage(
        &mut self,
        old: &LayoutResult,
        new: &LayoutResult,
        interaction: InteractionState,
        viewport: Rect,
    ) -> SurfaceDamage {
        self.take_incremental_damage_transformed(
            old,
            new,
            interaction,
            viewport,
            DamageTransform::identity(),
        )
    }

    /// Same resolution as [`Self::take_incremental_damage`] with an explicit logical-to-surface
    /// mapping. Used when a scaled, rotated or upscaled surface would otherwise collapse to Full.
    /// `viewport` is in surface coordinates. An invalid mapping is a conservative Full.
    pub fn take_incremental_damage_transformed(
        &mut self,
        old: &LayoutResult,
        new: &LayoutResult,
        interaction: InteractionState,
        viewport: Rect,
        transform: DamageTransform,
    ) -> SurfaceDamage {
        let dirty = std::mem::take(&mut self.dirty);
        self.pending_damage = SurfaceDamage::None;
        if !transform.is_valid()
            || dirty.full
            || new.revision != self.revision
            || dirty.nodes.len() > DAMAGE_DIRTY_NODE_LIMIT
        {
            return SurfaceDamage::Full;
        }
        resolve_node_damage(
            self,
            &dirty.nodes,
            old,
            new,
            interaction,
            viewport,
            transform,
        )
    }
}
