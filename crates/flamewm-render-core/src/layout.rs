use crate::model::*;
use std::collections::BTreeSet;

thread_local! {
    static LAYOUT_PASSES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Whole-document layout passes run on the calling thread (diagnostic counter for cache tests).
pub fn layout_passes_on_this_thread() -> u64 {
    LAYOUT_PASSES.with(std::cell::Cell::get)
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LayoutBox {
    pub rect: Rect,
}

/// One viewport geometry: the logical surface extent plus the UI scale it was
/// derived at. The retained surface rect is the only source; layout keys and
/// layout passes both read this value instead of re-deriving width/height/scale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Viewport {
    /// Logical (surface coordinate) width.
    pub width: f32,
    /// Logical (surface coordinate) height.
    pub height: f32,
    /// UI scale the logical extent was derived at (device pixels per logical unit).
    pub scale: f32,
}

impl Viewport {
    #[must_use]
    pub const fn new(width: f32, height: f32, scale: f32) -> Self {
        Self {
            width,
            height,
            scale,
        }
    }

    /// Retained device extent -> logical viewport at `scale`.
    #[must_use]
    pub fn from_device(device_width: f32, device_height: f32, scale: f32) -> Self {
        Self {
            width: device_width / scale,
            height: device_height / scale,
            scale,
        }
    }

    #[must_use]
    pub fn extent(self) -> (f32, f32) {
        (self.width, self.height)
    }

    /// Exact bits for a layout validity key: `((width, height), scale)`.
    #[must_use]
    pub fn key_bits(self) -> ((u32, u32), u32) {
        (
            (self.width.to_bits(), self.height.to_bits()),
            self.scale.to_bits(),
        )
    }
}

impl Default for Viewport {
    fn default() -> Self {
        Self {
            width: 0.0,
            height: 0.0,
            scale: 1.0,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct LayoutResult {
    pub boxes: Vec<LayoutBox>,
    /// Content extent per node in surface coordinates (viewport origin +
    /// intrinsic content size). Viewport is `boxes[index].rect`.
    pub contents: Vec<Rect>,
    /// Document revision the retained boxes were computed from.
    pub revision: u64,
    /// Cached z-order (ascending) for paint + hit-test walks. No re-sort.
    pub z_order: Vec<u32>,
}

impl LayoutResult {
    #[must_use]
    pub fn content_extent(&self, index: u32) -> Rect {
        self.contents
            .get(index as usize)
            .copied()
            .unwrap_or_default()
    }

    /// Pure viewport/content/offset -> metrics (thumb geometry included).
    /// Thumb minimum is 12px; no thumb when content fits.
    #[must_use]
    pub fn scroll_metrics(viewport: Rect, content: Rect, offset: ScrollState) -> ScrollMetrics {
        let max_x = (content.width - viewport.width).max(0.0);
        let max_y = (content.height - viewport.height).max(0.0);
        let offset = offset.clamped(max_x, max_y);
        ScrollMetrics {
            viewport,
            content,
            max_x,
            max_y,
            thumb_x: thumb_rect(
                viewport,
                content.width,
                viewport.width,
                offset.offset_x,
                true,
            ),
            thumb_y: thumb_rect(
                viewport,
                content.height,
                viewport.height,
                offset.offset_y,
                false,
            ),
        }
    }

    #[must_use]
    pub fn metrics_for(&self, index: u32, offset: ScrollState) -> ScrollMetrics {
        let viewport = self
            .boxes
            .get(index as usize)
            .map(|b| b.rect)
            .unwrap_or_default();
        Self::scroll_metrics(viewport, self.content_extent(index), offset)
    }

    pub fn hit_test_action(&self, document: &RuntimeDocument, x: f32, y: f32) -> Option<u32> {
        for index in self.z_order.iter().copied().rev() {
            let index = index as usize;
            // A z-order retained from another document must not panic the hit test.
            let Some(node) = document.document.nodes.get(index) else {
                continue;
            };
            if node.action.is_empty() {
                continue;
            }
            // CSS `pointer-events: none` (inherited at compile time): the node is not a target at
            // all, so it neither wins the hit nor ends the search for the node beneath it.
            if node.style.pointer_events == PointerEvents::None {
                continue;
            }
            // The rect test is a few compares; visibility walks the ancestors. Hit-test runs on every
            // pointer motion over every actionable node, so test the rect first and ask visibility
            // only for the nodes under the pointer. A missing box keeps its old meaning: it ends the
            // search only for a visible node.
            let Some(layout_box) = self.boxes.get(index) else {
                if document.is_effectively_visible(index as u32) {
                    return None;
                }
                continue;
            };
            if layout_box.rect.contains(x, y)
                && document.is_effectively_visible(index as u32)
                && self.inside_clipping_ancestors(document, index as u32, x, y)
            {
                return Some(index as u32);
            }
        }
        None
    }

    /// Clipped content is not a hit target: the point must lie inside the box of every clipping
    /// ancestor, as paint clips it there (CSS hit testing; `.vendor/creamui-main` intersects each
    /// hit rect with its `effective_clip`). Boxes already carry scroll translation, so an
    /// ancestor's box is its visible viewport.
    #[must_use]
    pub fn inside_clipping_ancestors(
        &self,
        document: &RuntimeDocument,
        index: u32,
        x: f32,
        y: f32,
    ) -> bool {
        let mut current = index;
        while let Some(parent) = document
            .document
            .nodes
            .get(current as usize)
            .and_then(|node| node.parent)
        {
            let style = document.runtime_style_cow(parent, InteractionState::default());
            let parent_box = self
                .boxes
                .get(parent as usize)
                .map(|entry| entry.rect)
                .unwrap_or_default();
            if crate::paint::scroll_clip(&style, parent_box).is_some() && !parent_box.contains(x, y)
            {
                return false;
            }
            current = parent;
        }
        true
    }
}

pub struct LayoutEngine;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct IntrinsicSize {
    pub width: f32,
    pub height: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IntrinsicMeasureError {
    NonFinite,
    NonPositive,
    ExceedsConstraint,
}

impl std::fmt::Display for IntrinsicMeasureError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NonFinite => write!(f, "intrinsic constraint must be finite"),
            Self::NonPositive => write!(f, "intrinsic constraint must be positive"),
            Self::ExceedsConstraint => write!(f, "intrinsic size exceeds constraint"),
        }
    }
}

impl std::error::Error for IntrinsicMeasureError {}

/// Caller-retained scratch for repeated layout passes over one document.
///
/// The per-depth `layout_flex` rows keep their capacity between passes instead of being
/// reallocated on every recompute. Rows are cleared when a pass starts, so a later pass never
/// observes a previous pass's facts. Reuse it across passes with [`LayoutEngine::compute_with_scratch`].
#[derive(Default)]
pub struct LayoutScratch<'a> {
    flex_bases: Vec<Vec<FlexBase<'a>>>,
    flex_depth: usize,
}

/// One layout borrow scope: the document borrow and the reusable [`LayoutScratch`] kept together.
///
/// [`LayoutScratch`] borrows the document (flex rows hold `FlexBase<'a>`), so it cannot be stored
/// in a memo that outlives that borrow without self-reference. A context is the alternative: create
/// it once inside a function scope, then run any number of passes with [`LayoutContext::compute`],
/// which reuse the scratch rows' capacity.
///
/// No stale facts cross passes: every `compute` clears each scratch row and resets the depth before
/// laying out (see [`LayoutEngine::compute_with_scratch`]), so a later pass never observes an
/// earlier pass's rows, and each result equals [`LayoutEngine::compute`].
pub struct LayoutContext<'a> {
    document: &'a RuntimeDocument,
    scratch: LayoutScratch<'a>,
}

impl<'a> LayoutContext<'a> {
    pub fn new(document: &'a RuntimeDocument) -> Self {
        Self {
            document,
            scratch: LayoutScratch::default(),
        }
    }

    /// One whole-document pass into caller-owned buffers, reusing this context's scratch.
    /// Exactly [`LayoutEngine::compute_with`], with the scratch allocation kept across calls.
    pub fn compute(
        &mut self,
        viewport: Viewport,
        interaction: InteractionState,
        buffers: &mut LayoutResult,
    ) {
        LayoutEngine::compute_with_scratch(
            self.document,
            viewport,
            interaction,
            buffers,
            &mut self.scratch,
        );
    }
}

impl LayoutEngine {
    /// Outer intrinsic size of one document node under finite max constraints.
    pub fn measure_node(
        document: &RuntimeDocument,
        node: u32,
        max_w: f32,
        max_h: f32,
        interaction: InteractionState,
    ) -> Result<IntrinsicSize, IntrinsicMeasureError> {
        if !max_w.is_finite() || !max_h.is_finite() {
            return Err(IntrinsicMeasureError::NonFinite);
        }
        if max_w <= 0.0 || max_h <= 0.0 {
            return Err(IntrinsicMeasureError::NonPositive);
        }
        if (node as usize) >= document.document.nodes.len() {
            return Err(IntrinsicMeasureError::NonPositive);
        }
        let mut empty: Vec<LayoutBox> = Vec::new();
        let probe = Engine {
            document,
            interaction,
            boxes: &mut empty,
            measures: Default::default(),
            flex_bases: Vec::new(),
            flex_depth: 0,
            row_items: Default::default(),
        };
        // Finite popup constraint only; never f32::MAX here.
        let (w, h) = probe.measure_node(node, max_w, max_h);
        if !w.is_finite() || !h.is_finite() {
            return Err(IntrinsicMeasureError::NonFinite);
        }
        if w <= 0.0 || h <= 0.0 {
            return Err(IntrinsicMeasureError::NonPositive);
        }
        if w > max_w || h > max_h {
            return Err(IntrinsicMeasureError::ExceedsConstraint);
        }
        Ok(IntrinsicSize {
            width: w,
            height: h,
        })
    }

    /// Outer intrinsic size of the document root under finite max constraints.
    /// Uses `measure_node(root, max)` only; never reads
    /// `layout.contents[root]` / `content_extent(root)` (scroll metrics owner).
    pub fn measure_root(
        document: &RuntimeDocument,
        max_w: f32,
        max_h: f32,
        interaction: InteractionState,
    ) -> Result<IntrinsicSize, IntrinsicMeasureError> {
        Self::measure_node(document, document.document.root, max_w, max_h, interaction)
    }
    pub fn compute(
        document: &RuntimeDocument,
        viewport_width: f32,
        viewport_height: f32,
        interaction: InteractionState,
    ) -> LayoutResult {
        let mut buffers = LayoutResult::default();
        Self::compute_with(
            document,
            viewport_width,
            viewport_height,
            interaction,
            &mut buffers,
        );
        buffers
    }

    /// [`compute`] into caller-owned buffers. The memo owner keeps one
    /// `LayoutResult` per document and reuses its boxes/contents/z-order
    /// allocations on every recompute instead of reallocating them; every
    /// field is overwritten, so the result is exactly what `compute` returns.
    /// Buffers still borrowed by a consumer cannot be passed here (`&mut`).
    pub fn compute_with(
        document: &RuntimeDocument,
        viewport_width: f32,
        viewport_height: f32,
        interaction: InteractionState,
        buffers: &mut LayoutResult,
    ) {
        Self::compute_with_viewport(
            document,
            Viewport::new(viewport_width, viewport_height, 1.0),
            interaction,
            buffers,
        );
    }

    /// [`compute_with`] at an explicit [`Viewport`].
    pub fn compute_with_viewport(
        document: &RuntimeDocument,
        viewport: Viewport,
        interaction: InteractionState,
        buffers: &mut LayoutResult,
    ) {
        // One-pass scope: the context owns the scratch for exactly this pass, so the scratch
        // allocation story is unchanged for single-pass callers; multi-pass scopes create the
        // context once and call `compute` repeatedly to reuse the rows.
        let mut context = LayoutContext::new(document);
        context.compute(viewport, interaction, buffers);
    }

    /// [`compute_with`] plus caller-retained [`LayoutScratch`], so the scratch rows keep their
    /// capacity across passes. Every row is cleared at entry; the result equals [`compute`].
    pub fn compute_with_scratch<'a>(
        document: &'a RuntimeDocument,
        viewport: Viewport,
        interaction: InteractionState,
        buffers: &mut LayoutResult,
        scratch: &mut LayoutScratch<'a>,
    ) {
        LAYOUT_PASSES.with(|passes| passes.set(passes.get() + 1));
        // No cross-pass stale scratch: rows from a previous pass are dropped (capacity kept) and
        // the depth counter starts at zero before this pass takes the pool.
        for row in &mut scratch.flex_bases {
            row.clear();
        }
        scratch.flex_depth = 0;
        // Full layout is the sync point for pending isolated-geometry patches and the font snapshot.
        document.begin_layout_pass();
        let LayoutResult {
            boxes,
            contents,
            z_order,
            revision,
        } = buffers;
        let count = document.document.nodes.len();
        boxes.clear();
        boxes.resize(count, LayoutBox::default());
        contents.clear();
        z_order.clear();
        if count == 0 {
            *revision = document.revision();
            return;
        }
        // The pass memo outlives the layout walk so the scroll probe below can reuse it: both
        // measure the same document under the same interaction, so an entry measured at the same
        // constraint returns exactly the size a fresh probe memo would.
        let measures = {
            let mut engine = Engine {
                document,
                interaction,
                boxes: boxes.as_mut_slice(),
                measures: Default::default(),
                flex_bases: std::mem::take(&mut scratch.flex_bases),
                flex_depth: std::mem::take(&mut scratch.flex_depth),
                row_items: Default::default(),
            };
            engine.layout_node(NodePlace {
                index: document.document.root,
                x: 0.0,
                y: 0.0,
                avail_w: viewport.width.max(0.0),
                avail_h: viewport.height.max(0.0),
                forced_w: Some(viewport.width.max(0.0)),
                forced_h: Some(viewport.height.max(0.0)),
            });
            let measures = engine.measures;
            // Hand the rows back so the next pass reuses their allocations.
            scratch.flex_bases = engine.flex_bases;
            scratch.flex_depth = engine.flex_depth;
            measures
        };
        // Content extent: intrinsic measure unconstrained on the scroll axis.
        contents.resize(count, Rect::default());
        // One probe for every scrolling node. Measurement reads only the document and the
        // constraint, so a memo shared across probes returns exactly the size a fresh memo would,
        // while nested scroll containers stop re-measuring a subtree already measured above.
        let mut empty: Vec<LayoutBox> = Vec::new();
        let probe = Engine {
            document,
            interaction,
            boxes: &mut empty,
            measures,
            flex_bases: Vec::new(),
            flex_depth: 0,
            row_items: Default::default(),
        };
        for (index, entry) in boxes.iter().enumerate() {
            let style = document.runtime_style_cow(index as u32, interaction);
            // `runtime_style_cow` forces `display: none` for a hidden node, so this covers both a
            // hidden node and a compiled `display: none` without a second visibility lookup.
            if style.display == Display::None {
                contents[index] = entry.rect;
                continue;
            }
            let scrolls_x = matches!(
                style.overflow_x,
                Overflow::Auto | Overflow::Scroll | Overflow::Hidden
            );
            let scrolls_y = matches!(
                style.overflow_y,
                Overflow::Auto | Overflow::Scroll | Overflow::Hidden
            );
            if !scrolls_x && !scrolls_y {
                contents[index] = entry.rect;
                continue;
            }
            let avail_w = if scrolls_x {
                f32::MAX / 1024.0
            } else {
                entry.rect.width.max(0.0)
            };
            let measured = probe.scroll_content_extent(index as u32, avail_w);
            let content_w = if scrolls_x {
                measured.0.max(entry.rect.width)
            } else {
                entry.rect.width
            };
            let content_h = if scrolls_y {
                measured.1.max(entry.rect.height)
            } else {
                entry.rect.height
            };
            contents[index] = Rect {
                x: entry.rect.x,
                y: entry.rect.y,
                width: content_w,
                height: content_h,
            };
        }
        z_order.extend(0..document.document.nodes.len() as u32);
        if let Some(z_indices) = document.effective_z_indices() {
            // Identity is already ascending by (z, index) when effective z never
            // decreases in document order (e.g. overrides set in document order,
            // or every node inheriting one equal z); skip the sort then. The
            // check short-circuits at the first descent.
            let monotonic = z_indices.windows(2).all(|pair| pair[0] <= pair[1]);
            if !monotonic {
                // Keys are unique (index tiebreak), so unstable sort yields the same
                // order as the stable sort without its scratch allocation.
                z_order.sort_unstable_by_key(|&index| (z_indices[index as usize], index));
            }
        }
        *revision = document.revision();
    }
}

impl LayoutResult {
    /// Re-places the isolated absolute leaves in `nodes` inside the retained boxes. A leaf's box
    /// depends only on its parent's box, so the result equals a full compute. Changes nothing and
    /// returns false unless every node qualifies (see `isolated_leaf_parent`).
    pub(crate) fn patch_isolated(
        &mut self,
        document: &RuntimeDocument,
        interaction: InteractionState,
        nodes: &BTreeSet<u32>,
    ) -> bool {
        let count = document.document.nodes.len();
        if self.boxes.len() != count || self.contents.len() != count {
            return false;
        }
        let mut plan = Vec::with_capacity(nodes.len());
        for &index in nodes {
            let Some(parent) = isolated_leaf_parent(document, interaction, index, nodes) else {
                return false;
            };
            plan.push((index, parent));
        }
        let nodes = &document.document.nodes;
        let mut engine = Engine {
            document,
            interaction,
            boxes: &mut self.boxes,
            measures: Default::default(),
            flex_bases: Vec::new(),
            flex_depth: 0,
            row_items: Default::default(),
        };
        for &(index, parent) in &plan {
            // A full compute never visits a hidden box or its text, so they keep the default box.
            engine.boxes[index as usize] = LayoutBox::default();
            for child in engine.children(index) {
                engine.boxes[child as usize] = LayoutBox::default();
            }
            let rect = engine.boxes[parent as usize].rect;
            let padding = engine.style(parent).padding;
            engine.place_absolute_child(
                index,
                rect.x + padding.left,
                rect.y + padding.top,
                (rect.width - padding.horizontal()).max(0.0),
                (rect.height - padding.vertical()).max(0.0),
            );
        }
        for &(index, _) in &plan {
            // Non-scrolling box and text: their content extent is their box (see `compute`).
            self.contents[index as usize] = self.boxes[index as usize].rect;
            let mut child = nodes[index as usize].first_child;
            while let Some(current) = child {
                self.contents[current as usize] = self.boxes[current as usize].rect;
                child = nodes[current as usize].next_sibling;
            }
        }
        true
    }
}

/// Parent index when `index` is an absolutely positioned element holding nothing but text, whose
/// box is fixed by its parent's box alone. The element itself may be hidden. Rejects any node in
/// `moved` on the path to the root (its box moves too), any scrolling (Auto/Scroll) or
/// hidden-display ancestor, a scrolling box or text, flex parents, and non-element parents.
fn isolated_leaf_parent(
    document: &RuntimeDocument,
    interaction: InteractionState,
    index: u32,
    moved: &BTreeSet<u32>,
) -> Option<u32> {
    let node = &document.document.nodes[index as usize];
    let parent = node.parent?;
    if node.kind != NodeKind::Element {
        return None;
    }
    let scrolls = |style: &Style| {
        style.overflow_x != Overflow::Visible || style.overflow_y != Overflow::Visible
    };
    let style = document.runtime_style_cow(index, interaction);
    if style.position != Position::Absolute || scrolls(&style) {
        return None;
    }
    let mut child = node.first_child;
    while let Some(current) = child {
        let text = &document.document.nodes[current as usize];
        if text.kind != NodeKind::Text || scrolls(&document.runtime_style_cow(current, interaction))
        {
            return None;
        }
        child = text.next_sibling;
    }
    // A flex container offsets its absolute children by the flow cursor in a full compute, so a
    // block-origin placement would disagree with it. Such a parent takes the full compute.
    if document.runtime_style_cow(parent, interaction).display == Display::Flex {
        return None;
    }
    let mut ancestor = Some(parent);
    while let Some(current) = ancestor {
        let node = &document.document.nodes[current as usize];
        let style = document.runtime_style_cow(current, interaction);
        // Scrolling ancestors (Auto/Scroll) get their extents and offsets re-fitted after
        // compute; hidden ones do not move children and absolute children never size them.
        if moved.contains(&current)
            || node.kind != NodeKind::Element
            || style.display == Display::None
            || matches!(style.overflow_x, Overflow::Auto | Overflow::Scroll)
            || matches!(style.overflow_y, Overflow::Auto | Overflow::Scroll)
        {
            return None;
        }
        ancestor = node.parent;
    }
    Some(parent)
}

mod engine;
mod geometry;

use engine::*;
use geometry::*;

#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "layout_tests.rs"]
mod layout_tests;

#[cfg(test)]
mod memo_key_tests {
    use super::*;

    fn fixed(width: f32, height: f32) -> Style {
        Style {
            width: Length::Px(width),
            height: Length::Px(height),
            ..Style::default()
        }
    }

    fn node(
        parent: Option<u32>,
        first_child: Option<u32>,
        next_sibling: Option<u32>,
        style: Style,
    ) -> CompiledNode {
        CompiledNode {
            kind: NodeKind::Element,
            parent,
            first_child,
            next_sibling,
            id: String::new().into(),
            action: std::borrow::Cow::Borrowed(""),
            text: String::new().into(),
            image: None,
            style: style.into(),
            hover_style: None,
            active_style: None,
            focus_style: None,
        }
    }

    /// The probe memo is keyed by node and the exact available-size bits: an identical probe hits,
    /// a different constraint or node opens its own entry.
    #[test]
    fn probe_memo_keys_on_node_and_exact_constraint() {
        let document = RuntimeDocument::new(CompiledDocument {
            source_fingerprint: 0,
            root: 0,
            variables: Vec::new(),
            assets: Vec::new(),
            nodes: vec![
                node(None, Some(1), None, Style::default()),
                node(Some(0), None, Some(2), fixed(10.0, 10.0)),
                node(Some(0), None, None, fixed(10.0, 10.0)),
            ],
        })
        .expect("memo document validates");
        let mut boxes = vec![LayoutBox::default(); document.document.nodes.len()];
        let probe = Engine {
            document: &document,
            interaction: InteractionState::default(),
            boxes: &mut boxes,
            measures: Default::default(),
            flex_bases: Vec::new(),
            flex_depth: 0,
            row_items: Default::default(),
        };
        let first = probe.measure_node(0, 100.0, 50.0);
        assert_eq!(probe.measures.borrow().len(), 3);
        assert_eq!(probe.measure_node(0, 100.0, 50.0), first);
        assert_eq!(probe.measures.borrow().len(), 3, "identical probe hits");
        probe.measure_node(0, 100.0, 51.0);
        assert_eq!(
            probe.measures.borrow().len(),
            6,
            "different constraint opens new entries"
        );
        probe.measure_node(1, 100.0, 50.0);
        assert_eq!(
            probe.measures.borrow().len(),
            6,
            "measured node hits its entry"
        );
    }
}
