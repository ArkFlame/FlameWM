//! Scroll translation and clipping. The render-core paint/layout owners keep
//! per-node scroll offsets but never move descendants or clip them, so the
//! app applies both here: after layout, descendants of every
//! `overflow-y: auto|scroll` node shift by `-offset` (hit testing follows),
//! and paint groups nodes by their scroll-viewport chain with PushClip/PopClip.

use super::*;
use flamewm_render_core::{
    ChangeMark, Color, InteractionState as Interaction, LayoutChange, NodeKind, Overflow,
    ProgressFill, ScrollState, Style, glyphs::FamilyId,
};

pub(crate) fn is_scroll_container(
    document: &RuntimeDocument,
    index: u32,
    interaction: Interaction,
) -> bool {
    matches!(
        document.runtime_style_cow(index, interaction).overflow_y,
        Overflow::Auto | Overflow::Scroll
    )
}

/// Any element whose overflow clips its descendants to its box (`hidden`, `auto`, `scroll`).
/// Only `auto|scroll` also translate content by a scroll offset.
pub(crate) fn clips_descendants(
    document: &RuntimeDocument,
    index: u32,
    interaction: Interaction,
) -> bool {
    let style = document.runtime_style_cow(index, interaction);
    [style.overflow_x, style.overflow_y]
        .iter()
        .any(|mode| matches!(mode, Overflow::Hidden | Overflow::Auto | Overflow::Scroll))
}

fn children(document: &RuntimeDocument, index: u32) -> impl Iterator<Item = u32> + '_ {
    std::iter::successors(
        document.compiled().nodes[index as usize].first_child,
        |&c| document.compiled().nodes[c as usize].next_sibling,
    )
}

/// Sets each `overflow-y: auto|scroll` container's content height from its laid-out
/// descendants (bottom edge plus bottom padding). The engine's intrinsic measure returns an
/// explicit `height` unchanged, so a scroller whose size the app sets reports no overflow and
/// gets no track or thumb. Call on a fresh layout, before `translate_scrolled_content`.
pub(crate) fn fit_scroll_extents(
    layout: &mut LayoutResult,
    document: &RuntimeDocument,
    interaction: Interaction,
) {
    // One work stack reused across scrollers; each walk drains it back to empty.
    let mut pending: Vec<u32> = Vec::new();
    for index in 0..document.compiled().nodes.len() as u32 {
        if !document.is_visible(index) {
            continue;
        }
        let style = document.runtime_style_cow(index, interaction);
        if !matches!(style.overflow_y, Overflow::Auto | Overflow::Scroll) {
            continue;
        }
        let viewport = layout.boxes[index as usize].rect;
        let mut bottom = viewport.y + viewport.height;
        pending.extend(children(document, index));
        while let Some(child) = pending.pop() {
            let rect = layout.boxes[child as usize].rect;
            if rect.width > 0.0 && rect.height > 0.0 {
                bottom = bottom.max(rect.y + rect.height);
            }
            pending.extend(children(document, child));
        }
        let fitted = bottom - viewport.y + style.padding.bottom;
        let mut content = layout.contents[index as usize];
        content.x = viewport.x;
        content.y = viewport.y;
        content.height = content.height.max(fitted).max(viewport.height);
        layout.contents[index as usize] = content;
    }
}

/// Shifts every descendant of a scroll container by the clamped offset.
/// Call once per freshly computed layout.
pub(crate) fn translate_scrolled_content(
    layout: &mut LayoutResult,
    document: &RuntimeDocument,
    interaction: Interaction,
) {
    if document.compiled().nodes.is_empty() {
        return;
    }
    let mut stack = Vec::with_capacity(document.compiled().nodes.len());
    stack.push((document.compiled().root, 0.0f32, 0.0f32));
    while let Some((index, dx, dy)) = stack.pop() {
        let slot = index as usize;
        if dx != 0.0 || dy != 0.0 {
            layout.boxes[slot].rect.x += dx;
            layout.boxes[slot].rect.y += dy;
            layout.contents[slot].x += dx;
            layout.contents[slot].y += dy;
        }
        let (mut cdx, mut cdy) = (dx, dy);
        let style = document.runtime_style_cow(index, interaction);
        let scrolls_x = matches!(style.overflow_x, Overflow::Auto | Overflow::Scroll);
        let scrolls_y = matches!(style.overflow_y, Overflow::Auto | Overflow::Scroll);
        if scrolls_x || scrolls_y {
            let offset = document.scroll_offset(index);
            let m = layout.metrics_for(index, offset);
            let offset = offset.clamped(m.max_x, m.max_y);
            if scrolls_x {
                cdx -= offset.offset_x;
            }
            if scrolls_y {
                cdy -= offset.offset_y;
            }
        }
        stack.extend(children(document, index).map(|c| (c, cdx, cdy)));
    }
}

/// Clip rectangles inherited by each node from its scroll/clip ancestors, and whether any
/// node clips at all.
/// One link of a clip chain: a clipping ancestor's rectangle plus a pointer to the chain of the
/// clipping ancestors above it. Chain 0 is the empty root (depth 0).
struct ClipChain {
    parent: u32,
    rect: Rect,
    depth: u32,
}

/// The document tree as flat arrays: nodes in pre-order with each subtree contiguous, so a walk
/// that skips hidden subtrees is a linear scan instead of a sibling-pointer chase through every
/// node. Compiled node links never change after load, so it is built once per document.
#[derive(Default)]
pub(crate) struct TreeIndex {
    key: Option<(usize, u32, usize)>,
    preorder: Vec<u32>,
    /// Pre-order position one past the subtree that starts at the same position.
    subtree_end: Vec<u32>,
    /// Parent of each node, `u32::MAX` for the root (or a detached node).
    parent: Vec<u32>,
}

impl TreeIndex {
    fn sync(&mut self, document: &RuntimeDocument) {
        let nodes = &document.compiled().nodes;
        let key = (
            nodes.len(),
            document.compiled().root,
            nodes.as_ptr() as usize,
        );
        if self.key == Some(key) {
            return;
        }
        self.key = Some(key);
        self.preorder.clear();
        self.parent.clear();
        self.parent.resize(nodes.len(), u32::MAX);
        let mut stack = vec![document.compiled().root];
        while let Some(index) = stack.pop() {
            self.preorder.push(index);
            for child in children(document, index) {
                self.parent[child as usize] = index;
                stack.push(child);
            }
        }
        let mut size = vec![1u32; nodes.len()];
        for &index in self.preorder.iter().rev() {
            let parent = self.parent[index as usize];
            if parent != u32::MAX {
                size[parent as usize] += size[index as usize];
            }
        }
        self.subtree_end = self
            .preorder
            .iter()
            .enumerate()
            .map(|(position, &index)| position as u32 + size[index as usize])
            .collect();
    }
}

/// Per-frame scratch of `build_clipped`, kept by the window so its buffers are reused.
#[derive(Default)]
pub(crate) struct PaintScratch {
    tree: TreeIndex,
    /// `is_effectively_visible` per node after a build.
    visible: Vec<bool>,
    child_chain: Vec<u32>,
    /// Clip-chain id per node for the current build.
    ids: Vec<u32>,
    /// Clip-chain arena for the current build; entry 0 is the empty root chain.
    chains: Vec<ClipChain>,
    /// Visible paint order for the current build.
    order: Vec<u32>,
    /// Clip rectangles of the run being emitted, outermost first.
    clip_rects: Vec<Rect>,
    /// `clips_descendants` per node from the last build, reused while the
    /// document reports no tracked change and the node's own interaction state
    /// was not touched: resolving a style per node on every hover is the cost.
    clips: Vec<bool>,
    clips_mark: Option<ChangeMark>,
    clips_interaction: Interaction,
}

/// Visibility and clip chains in one pass over the visible tree. `ids[node]` indexes `chains`,
/// the chain of clipping ancestors that `node` inherits. A chain is created only where a clipping
/// node's children begin, so unclipped subtrees share their parent's chain. Chains link to their
/// parent by index, so a clipping node costs one link rather than a copy of its whole ancestor
/// rectangle list. A hidden subtree paints nothing and is dropped from the paint order, so it is
/// skipped whole (most nodes of a pooled document are hidden).
fn clip_chains(
    document: &RuntimeDocument,
    layout: &LayoutResult,
    interaction: Interaction,
    scratch: &mut PaintScratch,
) -> bool {
    let count = document.compiled().nodes.len();
    scratch.tree.sync(document);
    scratch.visible.clear();
    scratch.visible.resize(count, false);
    scratch.child_chain.clear();
    scratch.child_chain.resize(count, 0);
    scratch.ids.clear();
    scratch.ids.resize(count, 0);
    scratch.chains.clear();
    scratch.chains.push(ClipChain {
        parent: 0,
        rect: Rect::default(),
        depth: 0,
    });
    // Interaction-only frames keep the change mark: only was/is hovered, active or
    // focused nodes can resolve a different style, so the rest reuse last frame's answer.
    // Any tracked change (including a font-only one) drops the reuse, the safe direction.
    let mark = scratch.clips_mark;
    let reuse_clips = scratch.clips.len() == count
        && mark.is_some_and(|mark| document.change_since(mark) == LayoutChange::Unchanged);
    let before = scratch.clips_interaction;
    scratch.clips.resize(count, false);
    let mut any_clip = false;
    {
        let PaintScratch {
            tree,
            visible,
            child_chain,
            ids,
            chains,
            clips,
            ..
        } = scratch;
        let mut position = 0;
        while position < tree.preorder.len() {
            let index = tree.preorder[position];
            if !document.is_visible(index) {
                position = tree.subtree_end[position] as usize;
                continue;
            }
            position += 1;
            let slot = index as usize;
            visible[slot] = true;
            let parent = tree.parent[slot];
            let mut id = if parent == u32::MAX {
                0
            } else {
                child_chain[parent as usize]
            };
            ids[slot] = id;
            let clips_here = if reuse_clips && !interaction_touches(index, before, interaction) {
                clips[slot]
            } else {
                clips_descendants(document, index, interaction)
            };
            clips[slot] = clips_here;
            if clips_here {
                let depth = chains[id as usize].depth + 1;
                chains.push(ClipChain {
                    parent: id,
                    rect: layout.boxes[slot].rect,
                    depth,
                });
                id = (chains.len() - 1) as u32;
                any_clip = true;
            }
            child_chain[slot] = id;
        }
    }
    scratch.clips_mark = Some(document.change_mark());
    scratch.clips_interaction = interaction;
    any_clip
}

/// Whether moving `before` -> `after` can change the resolved style of `index`: interaction
/// styles are selected by the node's own hover/active/focus membership, in either state.
fn interaction_touches(index: u32, before: Interaction, after: Interaction) -> bool {
    let touched = |state: Interaction| {
        state.hover == Some(index) || state.active == Some(index) || state.focus == Some(index)
    };
    touched(before) || touched(after)
}

/// Walks the visible part of the paint z-order in runs of equal clip chains (compared by
/// content, so run boundaries match a per-node comparison). `paint_run` appends the commands of
/// one contiguous run of z-order nodes; each run is wrapped in its PushClip/PopClip pairs.
/// `scratch.visible` is left holding `is_effectively_visible` per node.
fn build_clipped(
    document: &RuntimeDocument,
    layout: &mut LayoutResult,
    interaction: Interaction,
    scratch: &mut PaintScratch,
    mut out: Vec<PaintCommand>,
    spans: &mut Vec<PaintSpan>,
    mut paint_run: impl FnMut(&mut LayoutResult, &[u32], &mut Vec<PaintCommand>, &mut Vec<PaintSpan>),
) -> Vec<PaintCommand> {
    let any_clip = clip_chains(document, layout, interaction, scratch);
    let full_order = std::mem::take(&mut layout.z_order);
    // `out` is a recycled buffer from the caller; its contents are rebuilt from scratch.
    out.clear();
    out.reserve(full_order.len());
    {
        let PaintScratch {
            visible,
            order,
            chains,
            ids,
            clip_rects,
            ..
        } = scratch;
        order.clear();
        order.extend(
            full_order
                .iter()
                .copied()
                .filter(|&index| visible.get(index as usize).copied().unwrap_or(false)),
        );
        spans.clear();
        if !any_clip {
            paint_run(layout, order.as_slice(), &mut out, spans);
        } else {
            let mut start = 0;
            while start < order.len() {
                let id = ids[order[start] as usize];
                let mut end = start + 1;
                while end < order.len() {
                    let other = ids[order[end] as usize];
                    if other != id && !same_chain(chains.as_slice(), id, other) {
                        break;
                    }
                    end += 1;
                }
                chain_rects(chains.as_slice(), id, clip_rects);
                let mark = out.len();
                out.extend(
                    clip_rects
                        .iter()
                        .map(|&rect| PaintCommand::PushClip { rect }),
                );
                let inner = out.len();
                let span_mark = spans.len();
                paint_run(layout, &order[start..end], &mut out, spans);
                if out.len() == inner {
                    // The run painted nothing: drop its clip pairs and any spans it recorded, so
                    // no span points past the end of the command list.
                    out.truncate(mark);
                    spans.truncate(span_mark);
                } else {
                    out.extend(clip_rects.iter().map(|_| PaintCommand::PopClip));
                }
                start = end;
            }
        }
    }
    layout.z_order = full_order;
    out
}

/// Whether two chains hold the same rectangles in the same order (outermost first). Walks both
/// chains from the innermost link, so it returns the same answer as comparing their full lists.
fn same_chain(chains: &[ClipChain], mut a: u32, mut b: u32) -> bool {
    loop {
        if a == b {
            return true;
        }
        let (ca, cb) = (&chains[a as usize], &chains[b as usize]);
        if ca.depth != cb.depth || ca.rect != cb.rect {
            return false;
        }
        if ca.depth == 0 {
            return true;
        }
        a = ca.parent;
        b = cb.parent;
    }
}

/// The rectangles of a chain, outermost first, written into `rects` (cleared first).
fn chain_rects(chains: &[ClipChain], mut id: u32, rects: &mut Vec<Rect>) {
    rects.clear();
    while chains[id as usize].depth > 0 {
        rects.push(chains[id as usize].rect);
        id = chains[id as usize].parent;
    }
    rects.reverse();
}

/// Paint commands with each scroll container's descendants clipped to its
/// viewport. `layout` must already be translated. Full rebuild: the reference
/// that `build_scrolled_paint_cached` must match.
#[cfg(test)]
pub(crate) fn build_scrolled_paint(
    document: &RuntimeDocument,
    layout: &mut LayoutResult,
    interaction: Interaction,
) -> Vec<PaintCommand> {
    build_clipped(
        document,
        layout,
        interaction,
        &mut PaintScratch::default(),
        Vec::new(),
        &mut Vec::new(),
        |layout, nodes, out, _spans| {
            layout.z_order.clear();
            layout.z_order.extend_from_slice(nodes);
            out.extend(build_paint_commands_with_scroll(
                document,
                layout,
                interaction,
                &|i| document.scroll_offset(i),
            ));
        },
    )
}

/// Per-node paint memo kept across frames by the window. A node's emitted commands are a
/// pure function of the inputs captured in `NodeKey` plus document colour variables. Equal
/// generations therefore emit identical commands; span boundaries must also match.
#[derive(Default)]
pub(crate) struct PaintNodeCache {
    variables: Vec<Color>,
    /// Boxed: most nodes of a large pooled document are hidden and keep only an empty slot.
    nodes: Vec<Option<Box<NodeEntry>>>,
    scratch: PaintScratch,
    /// Command buffer handed back by the caller after the previous frame's list was diffed.
    /// The next build fills it instead of allocating a fresh list on every hover.
    spare: Vec<PaintCommand>,
    spans: Vec<PaintSpan>,
    /// Document change mark of the previous build: while nothing is tracked since it, only
    /// was/is hovered, active or focused nodes can resolve a different style.
    mark: Option<ChangeMark>,
    interaction: Interaction,
    /// Monotonic generation allocator. Never reset when `nodes` is cleared (document-size or
    /// colour-variable change), so a re-emitted node can never reuse the generation a retained
    /// span still carries; 0 and `u64::MAX` (the unmemoised-image marker) are skipped.
    next_generation: u64,
    #[cfg(test)]
    hits: usize,
    #[cfg(test)]
    misses: usize,
}

impl PaintNodeCache {
    /// Returns a command list that the caller no longer needs so the next build can reuse its
    /// capacity. Keeps whichever buffer is larger.
    pub(crate) fn recycle_commands(&mut self, mut buf: Vec<PaintCommand>) {
        buf.clear();
        if buf.capacity() > self.spare.capacity() {
            self.spare = buf;
        }
    }
}

struct NodeEntry {
    key: NodeKey,
    style: Style,
    commands: Vec<PaintCommand>,
    generation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PaintSpan {
    pub(crate) node: u32,
    pub(crate) start: u32,
    pub(crate) end: u32,
    pub(crate) generation: u64,
}

pub(crate) type Span = PaintSpan;

/// Every input the emission of one visible node reads: its kind, resolved style, layout box and
/// content extent, text, text family and shadow gate, progress fill, node backdrop, and its own
/// scroll state. The kind selects the emission branch (background, text, or image), so a node
/// whose kind changed under an equal style must miss — in particular becoming an image must not
/// replay the previous kind's commands past the never-memoise-images guard below. The style,
/// progress, family, and shadow gate live outside `Style`, so a paint-only
/// revision bump that leaves the style equal must still miss here. Hidden nodes (including
/// ancestors) emit nothing and are not memoised, and ancestor clips are applied per run outside
/// the memo. Image nodes are never memoised because their emission reads asset pixels and
/// revisions.
struct NodeKey {
    kind: NodeKind,
    rect: Rect,
    content: Rect,
    text: String,
    family: Option<FamilyId>,
    text_shadow: bool,
    progress: Option<ProgressFill>,
    blur: Option<u8>,
    scroll: ScrollState,
}

fn node_rect(layout: &LayoutResult, index: u32) -> Rect {
    layout
        .boxes
        .get(index as usize)
        .map(|entry| entry.rect)
        .unwrap_or_default()
}

impl NodeKey {
    fn capture(
        document: &RuntimeDocument,
        layout: &LayoutResult,
        _interaction: Interaction,
        index: u32,
    ) -> Self {
        Self {
            kind: document.compiled().nodes[index as usize].kind,
            rect: node_rect(layout, index),
            content: layout.content_extent(index),
            text: document.text_for(index).to_owned(),
            family: document.text_family_for(index).cloned(),
            text_shadow: document.ui_text_shadow(),
            progress: document.progress_fill(index),
            blur: document.node_backdrop_blur(index),
            scroll: document.scroll_offset(index),
        }
    }

    fn matches(
        &self,
        document: &RuntimeDocument,
        layout: &LayoutResult,
        _interaction: Interaction,
        index: u32,
    ) -> bool {
        self.kind == document.compiled().nodes[index as usize].kind
            && self.blur == document.node_backdrop_blur(index)
            && self.scroll == document.scroll_offset(index)
            && self.rect == node_rect(layout, index)
            && self.content == layout.content_extent(index)
            && self.text == document.text_for(index)
            && self.family.as_ref() == document.text_family_for(index)
            && self.text_shadow == document.ui_text_shadow()
            && self.progress == document.progress_fill(index)
    }

    fn style_matches(
        document: &RuntimeDocument,
        interaction: Interaction,
        index: u32,
        cached_style: &Style,
    ) -> bool {
        *cached_style == *document.runtime_style_cow(index, interaction)
    }
}

/// Appends the commands of `nodes` (a contiguous z-order run), replaying each memoised node
/// whose inputs are unchanged and re-emitting only the others, one node at a time.
fn paint_memo(
    document: &RuntimeDocument,
    cache: &mut PaintNodeCache,
    interaction: Interaction,
    layout: &mut LayoutResult,
    nodes: &[u32],
    out: &mut Vec<PaintCommand>,
    spans: &mut Vec<PaintSpan>,
) {
    let unchanged = cache
        .mark
        .is_some_and(|mark| document.change_since(mark) == LayoutChange::Unchanged);
    let before = cache.interaction;
    for &index in nodes {
        let command_start = out.len();
        let style_may_change = !unchanged || interaction_touches(index, before, interaction);
        let slot = &mut cache.nodes[index as usize];
        if let Some(entry) = slot.as_ref().filter(|entry| {
            entry.key.matches(document, layout, interaction, index)
                && (!style_may_change
                    || NodeKey::style_matches(document, interaction, index, &entry.style))
        }) {
            out.extend_from_slice(&entry.commands);
            spans.push(PaintSpan {
                node: index,
                start: command_start as u32,
                end: out.len() as u32,
                generation: entry.generation,
            });
            #[cfg(test)]
            {
                cache.hits += 1;
            }
            continue;
        }
        #[cfg(test)]
        {
            cache.misses += 1;
        }
        let is_image = document.compiled().nodes[index as usize].kind == NodeKind::Image;
        if !is_image {
            let key = NodeKey::capture(document, layout, interaction, index);
            let style = document.runtime_style(index, interaction);
            layout.z_order.clear();
            layout.z_order.push(index);
            let commands = build_paint_commands_with_scroll(document, layout, interaction, &|i| {
                document.scroll_offset(i)
            });
            out.extend_from_slice(&commands);
            // Allocate from the cache-wide counter, not the slot: the slot is cleared on
            // document-size/colour-variable changes and on hidden frames, and restarting at 1
            // could collide with the generation in the retained span for this node.
            let generation = loop {
                cache.next_generation = cache.next_generation.wrapping_add(1);
                if cache.next_generation != 0 && cache.next_generation != u64::MAX {
                    break cache.next_generation;
                }
            };
            *slot = Some(Box::new(NodeEntry {
                key,
                style,
                commands,
                generation,
            }));
            spans.push(PaintSpan {
                node: index,
                start: command_start as u32,
                end: out.len() as u32,
                generation,
            });
        } else {
            layout.z_order.clear();
            layout.z_order.push(index);
            let commands = build_paint_commands_with_scroll(document, layout, interaction, &|i| {
                document.scroll_offset(i)
            });
            out.extend(commands);
            *slot = None;
            // Unmemoised (image) nodes get the always-diff generation so the span fast path
            // never skips their commands.
            spans.push(PaintSpan {
                node: index,
                start: command_start as u32,
                end: out.len() as u32,
                generation: u64::MAX,
            });
        }
    }
}

/// Same output as `build_scrolled_paint`, re-emitting only the nodes whose inputs changed
/// since the previous call that used `cache`.
pub(crate) fn build_scrolled_paint_cached(
    document: &RuntimeDocument,
    layout: &mut LayoutResult,
    interaction: Interaction,
    cache: &mut PaintNodeCache,
) -> Vec<PaintCommand> {
    cache.spans.clear();
    let count = document.compiled().nodes.len();
    if cache.nodes.len() != count || cache.variables != document.variable_values {
        cache.nodes.clear();
        cache.nodes.resize_with(count, || None);
        cache.variables.clone_from(&document.variable_values);
    }
    let mut scratch = std::mem::take(&mut cache.scratch);
    let spare = std::mem::take(&mut cache.spare);
    // The span row is filled during the walk: take it out so the callback can borrow the
    // rest of the cache mutably, then hand it back.
    let mut spans = std::mem::take(&mut cache.spans);
    let out = build_clipped(
        document,
        layout,
        interaction,
        &mut scratch,
        spare,
        &mut spans,
        |layout, nodes, out, spans| {
            paint_memo(document, cache, interaction, layout, nodes, out, spans);
        },
    );
    cache.spans = spans;
    // Spans are finalized after clipping so each node owns its complete emitted range.
    for (slot, &shown) in cache.nodes.iter_mut().zip(&scratch.visible) {
        if !shown {
            *slot = None;
        }
    }
    cache.scratch = scratch;
    cache.mark = Some(document.change_mark());
    cache.interaction = interaction;
    out
}

pub(crate) fn take_paint_spans(cache: &mut PaintNodeCache) -> Vec<PaintSpan> {
    std::mem::take(&mut cache.spans)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flamewm_render_core::{
        CompiledDocument, CompiledNode, Length, NodeKind, ScrollDelta, Style,
    };

    /// Scroll container (auto height, viewport forced to the surface) whose
    /// single child is taller than the viewport; the layout engine measures
    /// scroll extent from auto-height content, as the settings page does.
    fn fixture() -> RuntimeDocument {
        fixture_with_height(None)
    }

    #[test]
    fn tree_index_keeps_every_subtree_contiguous() {
        let document = fixture();
        let mut tree = TreeIndex::default();
        tree.sync(&document);
        assert_eq!(tree.preorder.len(), document.compiled().nodes.len());
        assert_eq!(tree.preorder[0], document.compiled().root);
        for (position, &index) in tree.preorder.iter().enumerate() {
            let end = tree.subtree_end[position] as usize;
            assert!(end > position && end <= tree.preorder.len());
            for &inner in &tree.preorder[position + 1..end] {
                let mut ancestor = tree.parent[inner as usize];
                while ancestor != index && ancestor != u32::MAX {
                    ancestor = tree.parent[ancestor as usize];
                }
                assert_eq!(
                    ancestor, index,
                    "node {inner} sits inside subtree of {index}"
                );
            }
        }
    }

    fn fixture_with_height(height: Option<f32>) -> RuntimeDocument {
        let mut scroller = Style {
            width: Length::Px(300.0),
            overflow_y: Overflow::Auto,
            ..Style::default()
        };
        if let Some(h) = height {
            scroller.height = Length::Px(h);
        }
        let mut tall = Style {
            width: Length::Px(180.0),
            height: Length::Px(500.0),
            ..Style::default()
        };
        tall.background =
            flamewm_render_core::ColorValue::Literal(flamewm_render_core::Color::rgb(9, 9, 9));
        let node = |parent, first_child, style: Style| CompiledNode {
            kind: NodeKind::Element,
            parent,
            first_child,
            next_sibling: None,
            id: std::borrow::Cow::Borrowed(""),
            action: std::borrow::Cow::Borrowed(""),
            text: std::borrow::Cow::Borrowed(""),
            image: None,
            style: style.into(),
            hover_style: None,
            active_style: None,
            focus_style: None,
        };
        RuntimeDocument::new(CompiledDocument {
            source_fingerprint: 0,
            root: 0,
            variables: Vec::new(),
            assets: Vec::new(),
            nodes: vec![node(None, Some(1), scroller), node(Some(0), None, tall)],
        })
        .expect("scroll fixture is a valid document")
    }

    #[test]
    fn cached_build_records_spans_that_index_its_commands() {
        let doc = fixture();
        let it = Interaction::default();
        let mut cache = PaintNodeCache::default();
        let mut layout = LayoutEngine::compute(&doc, 300.0, 100.0, it);
        let commands = build_scrolled_paint_cached(&doc, &mut layout, it, &mut cache);
        let spans = take_paint_spans(&mut cache);
        assert!(
            !spans.is_empty(),
            "the clipped walk must keep the spans that paint_memo records"
        );
        let mut prev_end = 0u32;
        for span in &spans {
            assert!(span.start >= prev_end, "spans are ordered and disjoint");
            assert!(span.start <= span.end);
            assert!(
                span.end as usize <= commands.len(),
                "span stays inside the command list"
            );
            prev_end = span.end;
        }
    }

    #[test]
    fn scrolled_descendant_moves_up_and_is_clipped_to_viewport() {
        let mut doc = fixture();
        let it = Interaction::default();
        let mut layout = LayoutEngine::compute(&doc, 300.0, 100.0, it);
        let max_y = layout.metrics_for(0, Default::default()).max_y;
        assert_eq!(max_y, 400.0);
        doc.apply_scroll_delta(0, ScrollDelta { dx: 0.0, dy: 48.0 }, (0.0, max_y));
        translate_scrolled_content(&mut layout, &doc, it);
        assert_eq!(layout.boxes[1].rect.y, -48.0);
        assert_eq!(layout.boxes[0].rect.y, 0.0, "container itself stays put");

        let commands = build_scrolled_paint(&doc, &mut layout, it);
        let viewport = layout.boxes[0].rect;
        let push = commands
            .iter()
            .position(|c| matches!(c, PaintCommand::PushClip { rect } if *rect == viewport))
            .expect("descendants are clipped to the scroller viewport");
        let fill = commands
            .iter()
            .position(|c| matches!(c, PaintCommand::FillRect { rect, .. } if rect.y == -48.0))
            .expect("tall child painted at shifted position");
        assert!(push < fill);
        assert!(matches!(commands.last(), Some(PaintCommand::PopClip)));
    }

    #[test]
    fn explicit_height_scroller_gets_extent_from_taller_child() {
        let mut doc = fixture_with_height(Some(100.0));
        let it = Interaction::default();
        let mut layout = LayoutEngine::compute(&doc, 300.0, 100.0, it);
        assert_eq!(
            layout.metrics_for(0, Default::default()).max_y,
            400.0,
            "engine reports the flow-children extent for an explicit height (d7143756)"
        );
        fit_scroll_extents(&mut layout, &doc, it);
        let max_y = layout.metrics_for(0, Default::default()).max_y;
        assert_eq!(max_y, 400.0);
        doc.apply_scroll_delta(
            0,
            ScrollDelta {
                dx: 0.0,
                dy: 1000.0,
            },
            (0.0, max_y),
        );
        assert_eq!(doc.scroll_offset(0).offset_y, 400.0);
    }

    #[test]
    fn offset_beyond_content_is_clamped_by_translation() {
        let mut doc = fixture();
        let it = Interaction::default();
        let mut layout = LayoutEngine::compute(&doc, 300.0, 100.0, it);
        doc.set_scroll_offset(
            0,
            flamewm_render_core::ScrollState {
                offset_x: 0.0,
                offset_y: 9999.0,
            },
            (0.0, f32::MAX),
        );
        translate_scrolled_content(&mut layout, &doc, it);
        assert_eq!(layout.boxes[1].rect.y, -400.0);
    }

    const BENCH_ROWS: usize = 42;
    // Mirrors the terminal UI run pool (flamewm-terminal/src/pool.rs); this crate cannot import it.
    const POOL_ROWS: usize = 96;
    const POOL_RUNS: usize = 28;

    fn run_id(row: usize, slot: usize) -> String {
        format!("r{row}s{slot}")
    }

    /// Terminal-shaped document: a root holding the whole run pool (`POOL_ROWS` x `POOL_RUNS`
    /// absolutely positioned text nodes, ids as the UI pool emits them). Rows from
    /// `visible_rows` on are hidden, like unused pool slots.
    fn terminal_fixture(visible_rows: usize) -> RuntimeDocument {
        pool_fixture(POOL_ROWS, POOL_RUNS, visible_rows, 700.0)
    }

    /// `pool_fixture` with the terminal's pool shape and an overflowing root (`root_height`).
    fn pool_fixture(
        rows: usize,
        slots: usize,
        visible_rows: usize,
        root_height: f32,
    ) -> RuntimeDocument {
        let root = Style {
            width: Length::Px(800.0),
            height: Length::Px(root_height),
            overflow_y: Overflow::Auto,
            ..Style::default()
        };
        let mut nodes = vec![CompiledNode {
            kind: NodeKind::Element,
            parent: None,
            first_child: Some(1),
            next_sibling: None,
            id: std::borrow::Cow::Borrowed("root"),
            action: std::borrow::Cow::Borrowed(""),
            text: std::borrow::Cow::Borrowed(""),
            image: None,
            style: root.into(),
            hover_style: None,
            active_style: None,
            focus_style: None,
        }];
        let count = rows * slots;
        for pool in 0..count {
            let (row, slot) = (pool / slots, pool % slots);
            let mut style = Style {
                position: flamewm_render_core::Position::Absolute,
                left: Length::Px((slot % 4) as f32 * 180.0),
                top: Length::Px(row as f32 * 16.0),
                width: Length::Px(170.0),
                height: Length::Px(16.0),
                ..Style::default()
            };
            if slot % 2 == 0 {
                style.background = flamewm_render_core::ColorValue::Variable(0);
            }
            if slot % 3 == 0 {
                style.color = flamewm_render_core::ColorValue::Variable(1);
            }
            let mut hover = style.clone();
            hover.background = flamewm_render_core::ColorValue::Literal(Color::rgb(200, 0, 0));
            nodes.push(CompiledNode {
                kind: NodeKind::Text,
                parent: Some(0),
                first_child: None,
                next_sibling: (pool + 1 < count).then_some(pool as u32 + 2),
                id: std::borrow::Cow::Owned(run_id(row, slot)),
                action: std::borrow::Cow::Borrowed(""),
                text: std::borrow::Cow::Owned(format!("row {row:02} run {slot:02} lorem")),
                image: None,
                style: style.into(),
                hover_style: Some(hover.into()),
                active_style: None,
                focus_style: None,
            });
        }
        let mut doc = RuntimeDocument::new(CompiledDocument {
            source_fingerprint: 0,
            root: 0,
            variables: vec![
                flamewm_render_core::ColorVariable {
                    name: std::borrow::Cow::Borrowed("accent"),
                    default: Color::rgb(10, 120, 200),
                },
                flamewm_render_core::ColorVariable {
                    name: std::borrow::Cow::Borrowed("muted"),
                    default: Color::rgb(90, 90, 90),
                },
            ],
            assets: Vec::new(),
            nodes,
        })
        .expect("terminal fixture is a valid document");
        for pool in 0..count {
            let (row, slot) = (pool / slots, pool % slots);
            if row >= visible_rows {
                doc.set_visible(&run_id(row, slot), false)
                    .expect("hide unused run");
            }
        }
        doc
    }

    /// Debug timing of the paint-command build under a one-character edit per frame: the full
    /// rebuild (reference) and the node-memo build, over the same edit sequence.
    /// Run: `cargo test -p flamewm-render-x11 scroll::tests::bench_one_char -- --ignored --nocapture`
    #[test]
    #[ignore = "debug timing; run with --ignored --nocapture"]
    fn bench_one_char_edit_paint_build() {
        let it = Interaction::default();
        const FRAMES: usize = 60;
        let (mut full, mut cached) = (std::time::Duration::ZERO, std::time::Duration::ZERO);
        let mut commands = 0usize;
        let mut doc = terminal_fixture(BENCH_ROWS);
        let mut cache = PaintNodeCache::default();
        for frame in 0..FRAMES {
            let row = frame % BENCH_ROWS;
            doc.set_text(
                &run_id(row, 0),
                format!("edit {frame:04} row {row:02} lorem"),
            )
            .expect("edit run text");
            let mut layout = LayoutEngine::compute(&doc, 800.0, 700.0, it);
            fit_scroll_extents(&mut layout, &doc, it);
            translate_scrolled_content(&mut layout, &doc, it);
            let start = std::time::Instant::now();
            let reference = build_scrolled_paint(&doc, &mut layout, it);
            full += start.elapsed();
            let start = std::time::Instant::now();
            let built = build_scrolled_paint_cached(&doc, &mut layout, it, &mut cache);
            cached += start.elapsed();
            assert!(built == reference, "frame {frame}: memo build diverged");
            commands += built.len();
            std::hint::black_box(&built);
        }
        let per = |spent: std::time::Duration| spent.as_secs_f64() * 1000.0 / FRAMES as f64;
        eprintln!(
            "build_scrolled_paint (debug, one-char edit, {FRAMES} frames, {} commands/frame): full rebuild avg {:.3} ms/frame, node memo avg {:.3} ms/frame",
            commands / FRAMES,
            per(full),
            per(cached)
        );
    }

    /// Deterministic xorshift64 so the differential sequences are reproducible.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }

        fn color(&mut self) -> Color {
            Color {
                r: self.below(256) as u8,
                g: self.below(256) as u8,
                b: self.below(256) as u8,
                a: self.below(256) as u8,
            }
        }
    }

    /// Builds the layout exactly as the window's redraw does (fit, then translate).
    fn fresh_layout(
        doc: &RuntimeDocument,
        width: f32,
        height: f32,
        it: Interaction,
    ) -> LayoutResult {
        let mut layout = LayoutEngine::compute(doc, width, height, it);
        fit_scroll_extents(&mut layout, doc, it);
        translate_scrolled_content(&mut layout, doc, it);
        layout
    }

    /// Random edits (single-character text, scroll, background/foreground/backdrop/visibility,
    /// resize, colour variable, interaction hover) against one persistent memo. After every
    /// edit the memo build must equal a full rebuild, and a repeated build with no edit must too.
    #[test]
    fn node_memo_matches_full_rebuild_over_random_edits() {
        const ROWS: usize = 8;
        const SLOTS: usize = 6;
        const STEPS: usize = 400;
        let mut doc = pool_fixture(ROWS, SLOTS, ROWS, 60.0);
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        let (mut width, mut height) = (800.0f32, 60.0f32);
        let mut it = Interaction::default();
        let mut cache = PaintNodeCache::default();
        let mut text_edit_misses = 0usize;
        let mut text_edits = 0usize;
        let mut extra = Vec::new();
        for step in 0..STEPS {
            let (row, slot) = (rng.below(ROWS), rng.below(SLOTS));
            let id = run_id(row, slot);
            let mut is_text_edit = false;
            let op = rng.below(10);
            match op {
                0 | 1 => {
                    is_text_edit = true;
                    let glyph = (b'a' + rng.below(26) as u8) as char;
                    let len = 1 + rng.below(12);
                    doc.set_text(&id, glyph.to_string().repeat(len))
                        .expect("text");
                }
                2 => {
                    let dy = rng.below(81) as f32 - 40.0;
                    doc.apply_scroll_delta(
                        0,
                        flamewm_render_core::ScrollDelta { dx: 0.0, dy },
                        (0.0, 400.0),
                    );
                }
                3 => doc
                    .set_background_color(&id, rng.color())
                    .expect("background"),
                4 => doc
                    .set_foreground_color(
                        &id,
                        flamewm_render_core::ColorValue::Literal(rng.color()),
                    )
                    .expect("foreground"),
                5 => doc.set_visible(&id, rng.below(2) == 0).expect("visible"),
                6 => {
                    let blur = (rng.below(2) == 0).then(|| 1 + rng.below(100) as u8);
                    doc.set_node_backdrop(&id, blur).expect("backdrop");
                }
                7 => {
                    width = 300.0 + rng.below(600) as f32;
                    height = 40.0 + rng.below(660) as f32;
                }
                8 => {
                    let name = if rng.below(2) == 0 { "accent" } else { "muted" };
                    doc.set_color_variable(name, rng.color()).expect("variable");
                }
                _ => {
                    // Hover moves the resolved style of one node (the hovered run gets a hover style).
                    let hover = (rng.below(2) == 0).then(|| (row * SLOTS + slot) as u32 + 1);
                    it = Interaction {
                        hover,
                        ..Interaction::default()
                    };
                }
            }
            let mut layout = fresh_layout(&doc, width, height, it);
            let reference = build_scrolled_paint(&doc, &mut layout, it);
            let before = cache.misses;
            let built = build_scrolled_paint_cached(&doc, &mut layout, it, &mut cache);
            assert!(
                built == reference,
                "step {step}: memo build diverged from full rebuild"
            );
            let again = build_scrolled_paint_cached(&doc, &mut layout, it, &mut cache);
            assert!(
                again == reference,
                "step {step}: repeated memo build diverged"
            );
            // Step 0 is the cold start (empty memo): every node emits once there.
            if is_text_edit && step > 0 {
                text_edits += 1;
                let missed = cache.misses - before;
                text_edit_misses += missed;
                if missed > 1 {
                    extra.push(format!("step {step} op {op} misses {missed}"));
                }
            }
        }
        assert!(
            cache.hits > cache.misses,
            "memo must replay most nodes, got {} hits / {} misses",
            cache.hits,
            cache.misses
        );
        assert!(
            extra.is_empty(),
            "a single-character edit must re-emit only its own node ({text_edit_misses} misses over {text_edits} edits): {extra:?}"
        );
    }

    /// A colour-variable change must reach memoised runs that resolve their colour through it.
    #[test]
    fn node_memo_follows_colour_variable_changes() {
        let mut doc = pool_fixture(2, 2, 2, 200.0);
        let it = Interaction::default();
        let mut cache = PaintNodeCache::default();
        let mut layout = fresh_layout(&doc, 800.0, 200.0, it);
        let first = build_scrolled_paint_cached(&doc, &mut layout, it, &mut cache);
        assert!(first == build_scrolled_paint(&doc, &mut layout, it));

        // Slot 0 of row 0 takes `muted` as its text colour (slot % 3 == 0).
        let muted = Color::rgb(7, 8, 9);
        doc.set_color_variable("muted", muted).expect("variable");
        let mut layout = fresh_layout(&doc, 800.0, 200.0, it);
        let reference = build_scrolled_paint(&doc, &mut layout, it);
        let built = build_scrolled_paint_cached(&doc, &mut layout, it, &mut cache);
        assert!(
            built == reference,
            "memo kept a colour from before the variable changed"
        );
        assert!(
            reference
                .iter()
                .any(|c| matches!(c, PaintCommand::Text { color, .. } if *color == muted)),
            "the changed variable colour is painted"
        );
    }
}
