//! Layout engine: per-pass node tree walk, measure memo and box placement.

use super::*;

/// Finite ceiling for a scroll content extent: `f32::MAX / 1024` leaves room for padding and
/// sums without rounding to infinity, so a scroll offset clamped to it stays a real number.
const SCROLL_EXTENT_CAP: f32 = f32::MAX / 1024.0;

/// Node, available-size bits and whether the node was forced to that width (a flex grow item,
/// see `measure_at_width`) -> measured size. A forced entry never shares a key with a natural one:
/// the same width can be a natural constraint for one caller and a forced width for another.
pub(super) type MeasureMemo = crate::hash::FastMap<(u32, u32, u32, bool), (f32, f32)>;

/// One flow child's main-axis facts kept from the styling walk for the placement pass.
/// The `Cow` stays borrowed for inherited styles, so keeping it costs no clone.
pub(super) type FlexBase<'a> = (
    u32,
    f32,
    (f32, f32),
    f32,
    bool,
    f32,
    std::borrow::Cow<'a, Style>,
);

/// One flow child of a row flex container, kept from its first measure to its grow pass in
/// `flow_extent`: child, resolved style, base main size and measured size.
pub(super) type RowItem<'a> = (u32, std::borrow::Cow<'a, Style>, f32, (f32, f32));

/// Placement request for one node during the layout walk: its index, top-left position,
/// available size, and the optional forced dimensions its parent resolved.
#[derive(Clone, Copy)]
pub(super) struct NodePlace {
    pub(super) index: u32,
    pub(super) x: f32,
    pub(super) y: f32,
    pub(super) avail_w: f32,
    pub(super) avail_h: f32,
    pub(super) forced_w: Option<f32>,
    pub(super) forced_h: Option<f32>,
}

pub(super) struct Engine<'a, 'b> {
    pub(super) document: &'a RuntimeDocument,
    pub(super) interaction: InteractionState,
    /// Caller-owned output rows. Independent of the document lifetime: the engine writes them
    /// during the walk and releases them on drop, so callers may read them again right after.
    pub(super) boxes: &'b mut [LayoutBox],
    /// `measure_node` and `measure_at_width` results for this pass, keyed by node, the exact
    /// available size bits and the forced flag.
    /// Measuring reads only the document, so a node measured twice under one constraint (by its
    /// parent's measure and again by its own layout) returns the stored size.
    pub(super) measures: std::cell::RefCell<MeasureMemo>,
    /// Per-depth scratch rows for `layout_flex`, indexed by concurrent flex nesting depth so a
    /// nested flex never reuses its parent's row. A row is taken and cleared on entry and restored
    /// on exit, keeping its capacity for later siblings at the same depth.
    pub(super) flex_bases: Vec<Vec<FlexBase<'a>>>,
    /// Number of `layout_flex` calls currently on the stack (the active pool depth).
    pub(super) flex_depth: usize,
    /// Free row-flex item lists for `flow_extent`. `flow_extent` is `&self` and recurses through
    /// `measure_node_styled`, so each call pops a list (or starts one) and pushes it back when done;
    /// nested rows use their own list, and capacity survives for later rows.
    pub(super) row_items: std::cell::RefCell<Vec<Vec<RowItem<'a>>>>,
}

impl<'a, 'b> Engine<'a, 'b> {
    pub(super) fn style(&self, index: u32) -> std::borrow::Cow<'a, Style> {
        self.document.runtime_style_cow(index, self.interaction)
    }

    /// Sibling-link walk in document order. Borrows the document (`'a`), not
    /// `self`, so callers may mutate boxes while iterating.
    pub(super) fn children(&self, index: u32) -> impl Iterator<Item = u32> + 'a {
        let document: &'a RuntimeDocument = self.document;
        let nodes = &document.document.nodes;
        let mut cursor = nodes[index as usize].first_child;
        std::iter::from_fn(move || {
            let child = cursor?;
            cursor = nodes[child as usize].next_sibling;
            Some(child)
        })
    }

    pub(super) fn measure_node(&self, index: u32, avail_w: f32, avail_h: f32) -> (f32, f32) {
        let style = self.style(index);
        self.measure_node_styled(index, avail_w, avail_h, &style)
    }

    /// [`measure_node`] with the caller's already-resolved style for `index`: the layout branch
    /// that just read it must not resolve the same style a second time.
    pub(super) fn measure_node_styled(
        &self,
        index: u32,
        avail_w: f32,
        avail_h: f32,
        style: &Style,
    ) -> (f32, f32) {
        let key = (index, avail_w.to_bits(), avail_h.to_bits(), false);
        if let Some(&size) = self.measures.borrow().get(&key) {
            return size;
        }
        let size = self.measure_node_uncached(index, avail_w, avail_h, style);
        self.measures.borrow_mut().insert(key, size);
        size
    }

    pub(super) fn measure_node_uncached(
        &self,
        index: u32,
        avail_w: f32,
        avail_h: f32,
        style: &Style,
    ) -> (f32, f32) {
        let node = &self.document.document.nodes[index as usize];
        if style.display == Display::None {
            return (0.0, 0.0);
        }
        if node.kind == NodeKind::Text {
            let text = self.document.text_for(index);
            // The node's family is a metric input: line breaks and width come from the face paint draws.
            let family = self
                .document
                .text_family_for(index)
                .map(crate::glyphs::FamilyId::name);
            let laid = crate::text_layout::layout_styled_in(
                family,
                text,
                style.font_size,
                style.font_weight,
                avail_w,
                style.text_wrap,
                style.break_anywhere,
                style.text_overflow,
            );
            return (
                clamp_length(laid.width, style.min_width, style.max_width, avail_w),
                clamp_length(laid.height, style.min_height, style.max_height, avail_h),
            );
        }
        if node.kind == NodeKind::Image {
            let (natural_w, natural_h) = node
                .image
                .and_then(|asset| self.document.document.assets.get(asset as usize))
                .map_or((0.0, 0.0), |asset| {
                    (asset.width as f32, asset.height as f32)
                });
            let width = style.width.resolve(avail_w).unwrap_or(natural_w);
            let height = style.height.resolve(avail_h).unwrap_or(natural_h);
            return (
                clamp_length(width, style.min_width, style.max_width, avail_w),
                clamp_length(height, style.min_height, style.max_height, avail_h),
            );
        }

        let explicit_w = style.width.resolve(avail_w);
        let explicit_h = style.height.resolve(avail_h);
        // Children wrap inside the box as painted: its width is clamped by min/max width first.
        let box_w = clamp_length(
            explicit_w.unwrap_or(avail_w),
            style.min_width,
            style.max_width,
            avail_w,
        );
        // A box with both dimensions explicit reads neither content extent below, so the
        // subtree is not measured at all in that case.
        let (content_w, content_h) = if explicit_w.is_some() && explicit_h.is_some() {
            (0.0, 0.0)
        } else {
            let inner_w = box_w.max(style.padding.horizontal()) - style.padding.horizontal();
            let inner_h = explicit_h.unwrap_or(avail_h).max(style.padding.vertical())
                - style.padding.vertical();
            self.flow_extent(index, style, inner_w, inner_h)
        };

        let width = explicit_w.unwrap_or(content_w + style.padding.horizontal());
        let height = explicit_h.unwrap_or(content_h + style.padding.vertical());
        (
            clamp_length(width, style.min_width, style.max_width, avail_w),
            clamp_length(height, style.min_height, style.max_height, avail_h),
        )
    }

    /// Size of a flex item whose width is forced to `width`: the main size a row gives it after
    /// grow. Memoized under its own forced key, because nested grow rows otherwise re-measure the
    /// same subtree once per enclosing row, multiplying the work at every nesting level. The
    /// result is a pure function of the node, `width` and `avail_h`: every caller passes the
    /// node's own resolved style for this pass, so the forced key names it exactly.
    fn measure_at_width(&self, index: u32, style: &Style, width: f32, avail_h: f32) -> (f32, f32) {
        let key = (index, width.to_bits(), avail_h.to_bits(), true);
        if let Some(&size) = self.measures.borrow().get(&key) {
            return size;
        }
        let mut forced = style.clone();
        forced.width = Length::Px(width);
        let size = self.measure_node_uncached(index, width, avail_h, &forced);
        self.measures.borrow_mut().insert(key, size);
        size
    }

    /// Intrinsic size of the flow children of `index` (absolute and hidden children excluded),
    /// ignoring the box's own explicit size. Shared by `measure_node` and `scroll_content_extent`.
    fn flow_extent(&self, index: u32, style: &Style, inner_w: f32, inner_h: f32) -> (f32, f32) {
        let mut content_w: f32 = 0.0;
        let mut content_h: f32 = 0.0;
        let mut flow_count = 0usize;
        match style.display {
            Display::None => return (0.0, 0.0),
            Display::Flex if style.flex_direction == FlexDirection::Row => {
                // Each item's final width follows `layout_flex`: its base width plus its share of
                // the free space. A grow item is measured at that width, so text wrapped inside it
                // sets the row height as painted rather than at its zero-basis minimum.
                let mut items = self.row_items.borrow_mut().pop().unwrap_or_default();
                let mut base_total = 0.0f32;
                let mut grow_total = 0.0f32;
                for child in self.children(index) {
                    let child_style = self.style(child);
                    if child_style.position == Position::Absolute
                        || child_style.display == Display::None
                    {
                        continue;
                    }
                    let measured = self.measure_node_styled(child, inner_w, inner_h, &child_style);
                    let base = child_style.width.resolve(inner_w).unwrap_or(measured.0);
                    base_total += base + child_style.margin.horizontal();
                    grow_total += child_style.flex_grow.max(0.0);
                    items.push((child, child_style, base, measured));
                }
                let gaps = style.gap * items.len().saturating_sub(1) as f32;
                let free = (inner_w - base_total - gaps).max(0.0);
                for (child, child_style, base, measured) in items.drain(..) {
                    let grow = child_style.flex_grow.max(0.0);
                    let mut width = measured.0;
                    let mut height = measured.1;
                    if grow > 0.0 && grow_total > 0.0 {
                        let final_w = clamp_length(
                            base + free * grow / grow_total,
                            child_style.min_width,
                            child_style.max_width,
                            inner_w,
                        );
                        height = self
                            .measure_at_width(child, &child_style, final_w, inner_h)
                            .1;
                        // A zero-basis item (`width: 0; flex-grow`) takes the row's free space, so
                        // the row reports that width. An auto-basis item reports only its content
                        // width, or a wrapper around a grow input would inflate to the full row.
                        if child_style.width.resolve(inner_w) == Some(0.0) {
                            width = final_w;
                        }
                    }
                    content_w += width + child_style.margin.horizontal();
                    content_h = content_h.max(height + child_style.margin.vertical());
                }
                content_w += gaps;
                self.row_items.borrow_mut().push(items);
            }
            // Block and column flex both stack children along the vertical axis.
            Display::Block | Display::Flex => {
                for child in self.children(index) {
                    let child_style = self.style(child);
                    if child_style.position == Position::Absolute
                        || child_style.display == Display::None
                    {
                        continue;
                    }
                    let (cw, ch) = self.measure_node_styled(child, inner_w, inner_h, &child_style);
                    content_w = content_w.max(cw + child_style.margin.horizontal());
                    content_h += ch + child_style.margin.vertical();
                    if flow_count > 0 {
                        content_h += style.gap;
                    }
                    flow_count += 1;
                }
            }
        }
        (content_w, content_h)
    }

    /// Scroll extent of a box: its flow children plus padding, measured unconstrained on the
    /// scroll axis. The box's own explicit height is not used, or a fixed-height scroller would
    /// report its viewport as its content and never scroll.
    pub(super) fn scroll_content_extent(&self, index: u32, box_w: f32) -> (f32, f32) {
        let style = self.style(index);
        let inner_w = box_w.max(style.padding.horizontal()) - style.padding.horizontal();
        let (content_w, content_h) = self.flow_extent(index, &style, inner_w, SCROLL_EXTENT_CAP);
        // Padding added to a capped extent can round up to infinity; cap the sum as well.
        (
            (content_w + style.padding.horizontal()).min(SCROLL_EXTENT_CAP),
            (content_h + style.padding.vertical()).min(SCROLL_EXTENT_CAP),
        )
    }

    pub(super) fn layout_node(&mut self, place: NodePlace) -> (f32, f32) {
        let style = self.style(place.index);
        self.layout_node_styled(place, &style)
    }

    /// [`layout_node`] with the caller's already-resolved style for `index`: each placement pass
    /// resolves a child's style once and must not resolve it again inside the node walk.
    fn layout_node_styled(&mut self, place: NodePlace, style: &Style) -> (f32, f32) {
        let NodePlace {
            index,
            x,
            y,
            avail_w,
            avail_h,
            forced_w,
            forced_h,
        } = place;
        let kind = self.document.document.nodes[index as usize].kind;
        if style.display == Display::None {
            self.boxes[index as usize].rect = Rect::default();
            return (0.0, 0.0);
        }

        if kind == NodeKind::Text || kind == NodeKind::Image {
            let (measured_w, measured_h) = self.measure_node_styled(index, avail_w, avail_h, style);
            let width =
                forced_w.unwrap_or_else(|| style.width.resolve(avail_w).unwrap_or(measured_w));
            let height =
                forced_h.unwrap_or_else(|| style.height.resolve(avail_h).unwrap_or(measured_h));
            let width = clamp_length(width, style.min_width, style.max_width, avail_w);
            let height = clamp_length(height, style.min_height, style.max_height, avail_h);
            self.boxes[index as usize].rect = Rect {
                x,
                y,
                width,
                height,
            };
            return (width, height);
        }

        let explicit_width = forced_w.or_else(|| style.width.resolve(avail_w));
        let mut height = forced_h.or_else(|| style.height.resolve(avail_h));
        let measured = if explicit_width.is_some() && height.is_some() {
            (0.0, 0.0)
        } else {
            self.measure_node_styled(index, avail_w, avail_h, style)
        };
        let mut width = explicit_width.unwrap_or(measured.0.min(avail_w));
        width = clamp_length(width, style.min_width, style.max_width, avail_w);
        let provisional_height = height.unwrap_or(measured.1.min(avail_h));
        let padding_h = style.padding.horizontal();
        let padding_v = style.padding.vertical();
        let content_x = x + style.padding.left;
        let content_y = y + style.padding.top;
        let content_w = (width - padding_h).max(0.0);
        let content_h = (provisional_height - padding_v).max(0.0);

        self.boxes[index as usize].rect = Rect {
            x,
            y,
            width,
            height: provisional_height,
        };
        let children = self.children(index);
        let consumed = match style.display {
            Display::None => (0.0, 0.0),
            Display::Block => self.layout_block(
                children, content_x, content_y, content_w, content_h, style.gap,
            ),
            Display::Flex => {
                self.layout_flex(children, content_x, content_y, content_w, content_h, style)
            }
        };

        if height.is_none() {
            height = Some(consumed.1 + padding_v);
        }
        let final_height = clamp_length(
            height.unwrap_or(0.0),
            style.min_height,
            style.max_height,
            avail_h,
        );
        self.boxes[index as usize].rect.height = final_height;

        self.layout_absolute_children(
            index,
            content_x,
            content_y,
            content_w,
            (final_height - padding_v).max(0.0),
        );
        (width, final_height)
    }

    pub(super) fn layout_block(
        &mut self,
        children: impl Iterator<Item = u32>,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        gap: f32,
    ) -> (f32, f32) {
        let mut cursor_y = y;
        let mut max_w: f32 = 0.0;
        let mut count = 0usize;
        for child in children {
            let child_style = self.style(child);
            if child_style.position == Position::Absolute || child_style.display == Display::None {
                continue;
            }
            if count > 0 {
                cursor_y += gap;
            }
            cursor_y += child_style.margin.top;
            let child_x = x + child_style.margin.left;
            let child_w = (width - child_style.margin.horizontal()).max(0.0);
            let forced_w = child_style.width.resolve(width).or(Some(child_w));
            let forced_h = child_style.height.resolve(height);
            let (actual_w, actual_h) = self.layout_node_styled(
                NodePlace {
                    index: child,
                    x: child_x,
                    y: cursor_y,
                    avail_w: child_w,
                    avail_h: height,
                    forced_w,
                    forced_h,
                },
                &child_style,
            );
            cursor_y += actual_h + child_style.margin.bottom;
            max_w = max_w.max(actual_w + child_style.margin.horizontal());
            count += 1;
        }
        (max_w, (cursor_y - y).max(0.0))
    }

    pub(super) fn layout_flex(
        &mut self,
        children: impl Iterator<Item = u32>,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        style: &Style,
    ) -> (f32, f32) {
        let is_row = style.flex_direction == FlexDirection::Row;
        let main_available = if is_row { width } else { height };
        let cross_available = if is_row { height } else { width };
        // One walk: each flow child is styled once and its main-axis facts are kept with its base
        // size, instead of re-resolving the same style in every later pass.
        // Take this depth's reusable row; nested flex uses the next depth, never this one.
        let depth = self.flex_depth;
        self.flex_depth = depth + 1;
        if self.flex_bases.len() <= depth {
            self.flex_bases.push(Vec::new());
        }
        let mut bases = std::mem::take(&mut self.flex_bases[depth]);
        bases.clear();
        for child in children {
            let child_style = self.style(child);
            if child_style.position != Position::Flow || child_style.display == Display::None {
                continue;
            }
            let margin_main = if is_row {
                child_style.margin.horizontal()
            } else {
                child_style.margin.vertical()
            };
            let measured = self.measure_node_styled(child, width, height, &child_style);
            let main = if is_row {
                child_style.width.resolve(width).unwrap_or(measured.0)
            } else {
                child_style.height.resolve(height).unwrap_or(measured.1)
            };
            let scrolls_on_main = if is_row {
                child_style.overflow_x
            } else {
                child_style.overflow_y
            } != Overflow::Visible;
            bases.push((
                child,
                main,
                measured,
                margin_main,
                scrolls_on_main,
                child_style.flex_grow.max(0.0),
                // Keep the resolved style with the base facts so the placement pass below does
                // not re-resolve the same node's style from the document a second time. Keep the
                // `Cow` as-is: `into_owned` would clone the whole `Style` for every inherited
                // (borrowed) child, while the placement pass only ever reads it.
                child_style,
            ));
        }
        if bases.is_empty() {
            self.flex_bases[depth] = bases;
            self.flex_depth = depth;
            return (0.0, 0.0);
        }
        let gap_total = style.gap * bases.len().saturating_sub(1) as f32;

        // Flex shrink (CSS default 1): when the items overflow the line, scroll containers give up
        // size down to their automatic minimum of 0 (CSS Flexbox 4.5), in proportion to their size.
        // Other items keep their content size as the minimum.
        // One scan accumulates the three sums below. Each sum keeps the exact f32 addition
        // order of its former `Iterator::sum`, so the layout is bit-identical.
        let mut margins_total = 0.0f32;
        let mut content_sum = 0.0f32;
        let mut shrinkable = 0.0f32;
        for base in &bases {
            margins_total += base.3;
            content_sum += base.1;
            if base.4 {
                shrinkable += base.1;
            }
        }
        let content_total = content_sum + margins_total + gap_total;
        let deficit = content_total - main_available;
        if deficit > 0.0 && shrinkable > 0.0 {
            let take = deficit.min(shrinkable);
            for base in &mut bases {
                if base.4 {
                    base.1 -= take * base.1 / shrinkable;
                }
            }
        }

        let mut total_base = gap_total;
        let mut total_grow = 0.0f32;
        for base in &bases {
            total_base += base.1 + base.3;
            total_grow += base.5;
        }

        let remaining = (main_available - total_base).max(0.0);
        let used_main = total_base + if total_grow > 0.0 { remaining } else { 0.0 };
        let slack = (main_available - used_main).max(0.0);
        let (mut cursor, distributed_gap) = match style.justify_content {
            JustifyContent::Start => (0.0, style.gap),
            JustifyContent::Center => (slack / 2.0, style.gap),
            JustifyContent::End => (slack, style.gap),
            JustifyContent::SpaceBetween if bases.len() > 1 => {
                (0.0, style.gap + slack / (bases.len() - 1) as f32)
            }
            JustifyContent::SpaceBetween => (slack / 2.0, style.gap),
        };

        let mut max_cross: f32 = 0.0;
        for (slot, base) in bases.iter().enumerate() {
            let (child, base_main, measured, _, _, flex_grow, child_style) = base;
            if slot > 0 {
                cursor += distributed_gap;
            }
            let grow = if total_grow > 0.0 {
                remaining * (*flex_grow / total_grow)
            } else {
                0.0
            };
            let main = *base_main + grow;
            let margin_main_before = if is_row {
                child_style.margin.left
            } else {
                child_style.margin.top
            };
            let margin_main_after = if is_row {
                child_style.margin.right
            } else {
                child_style.margin.bottom
            };
            let margin_cross_before = if is_row {
                child_style.margin.top
            } else {
                child_style.margin.left
            };
            let margin_cross_after = if is_row {
                child_style.margin.bottom
            } else {
                child_style.margin.right
            };
            cursor += margin_main_before;

            let explicit_cross = if is_row {
                child_style.height.resolve(height)
            } else {
                child_style.width.resolve(width)
            };
            let measured_cross = if is_row {
                if *flex_grow > 0.0 {
                    let final_w =
                        clamp_length(main, child_style.min_width, child_style.max_width, width);
                    self.measure_at_width(*child, child_style, final_w, height)
                        .1
                } else {
                    measured.1
                }
            } else {
                measured.0
            };
            let available_cross =
                (cross_available - margin_cross_before - margin_cross_after).max(0.0);
            let cross = match (explicit_cross, style.align_items) {
                (Some(value), _) => value.min(available_cross),
                (None, AlignItems::Stretch) => available_cross,
                (None, _) => measured_cross.min(available_cross),
            };
            let cross_offset = match style.align_items {
                AlignItems::Start | AlignItems::Stretch => margin_cross_before,
                AlignItems::Center => {
                    margin_cross_before + (available_cross - cross).max(0.0) / 2.0
                }
                AlignItems::End => margin_cross_before + (available_cross - cross).max(0.0),
            };

            let (child_x, child_y, forced_w, forced_h) = if is_row {
                (x + cursor, y + cross_offset, Some(main), Some(cross))
            } else {
                (x + cross_offset, y + cursor, Some(cross), Some(main))
            };
            let (actual_w, actual_h) = self.layout_node_styled(
                NodePlace {
                    index: *child,
                    x: child_x,
                    y: child_y,
                    avail_w: width,
                    avail_h: height,
                    forced_w,
                    forced_h,
                },
                child_style,
            );
            let actual_cross = if is_row { actual_h } else { actual_w };
            max_cross = max_cross.max(actual_cross + margin_cross_before + margin_cross_after);
            cursor += main + margin_main_after;
        }

        let result = if is_row {
            (cursor, max_cross)
        } else {
            (max_cross, cursor)
        };
        self.flex_bases[depth] = bases;
        self.flex_depth = depth;
        result
    }

    pub(super) fn layout_absolute_children(
        &mut self,
        parent: u32,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
    ) {
        for child in self.children(parent) {
            self.place_absolute_child(child, x, y, width, height);
        }
    }

    /// Places one absolutely positioned child inside its containing block. Shared by the full
    /// layout pass and the isolated geometry patch so both produce identical boxes.
    pub(super) fn place_absolute_child(
        &mut self,
        child: u32,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
    ) {
        let style = self.style(child);
        if style.position != Position::Absolute || style.display == Display::None {
            return;
        }
        {
            let left = style.left.resolve_offset(width);
            let right = style.right.resolve_offset(width);
            let top = style.top.resolve_offset(height);
            let bottom = style.bottom.resolve_offset(height);
            let forced_w = style.width.resolve(width).or_else(|| match (left, right) {
                (Some(left), Some(right)) => Some((width - left - right).max(0.0)),
                _ => None,
            });
            let forced_h = style
                .height
                .resolve(height)
                .or_else(|| match (top, bottom) {
                    (Some(top), Some(bottom)) => Some((height - top - bottom).max(0.0)),
                    _ => None,
                });
            let measured = self.measure_node_styled(child, width, height, &style);
            // Clamp before anchoring: a right or bottom anchor places the box by this size, and
            // the placement pass clamps it again, so an unclamped size would leave the box short
            // of its anchored edge.
            let child_w = clamp_length(
                forced_w.unwrap_or(measured.0),
                style.min_width,
                style.max_width,
                width,
            );
            let child_h = clamp_length(
                forced_h.unwrap_or(measured.1),
                style.min_height,
                style.max_height,
                height,
            );
            let child_x =
                x + left.unwrap_or_else(|| right.map_or(0.0, |value| width - value - child_w));
            let child_y =
                y + top.unwrap_or_else(|| bottom.map_or(0.0, |value| height - value - child_h));
            self.layout_node_styled(
                NodePlace {
                    index: child,
                    x: child_x,
                    y: child_y,
                    avail_w: width,
                    avail_h: height,
                    forced_w: Some(child_w),
                    forced_h: Some(child_h),
                },
                &style,
            );
        }
    }
}
