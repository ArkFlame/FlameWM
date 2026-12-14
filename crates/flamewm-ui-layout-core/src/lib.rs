//! Renderer-neutral stack/grid/form layout solver ported from the native Flame UI layer.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use flamewm_api::{Rect, Size};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Insets {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Insets {
    #[must_use]
    pub const fn all(value: i32) -> Self {
        Self {
            left: value,
            top: value,
            right: value,
            bottom: value,
        }
    }

    #[must_use]
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MeasureMode {
    Fixed,
    #[default]
    Content,
    Flex,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Alignment {
    Start,
    Center,
    End,
    #[default]
    Stretch,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Measure {
    pub mode: MeasureMode,
    pub value: i32,
    pub minimum: i32,
    /// `None` means unbounded.
    pub maximum: Option<i32>,
}

impl Measure {
    #[must_use]
    pub const fn fixed(value: i32) -> Self {
        Self {
            mode: MeasureMode::Fixed,
            value,
            minimum: 0,
            maximum: None,
        }
    }

    #[must_use]
    pub const fn flex(weight: i32) -> Self {
        Self {
            mode: MeasureMode::Flex,
            value: weight,
            minimum: 0,
            maximum: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LayoutSpec {
    pub width: Measure,
    pub height: Measure,
    pub horizontal: Alignment,
    pub vertical: Alignment,
    pub visible: bool,
    /// Caller-measured content extent. This crate holds no measure cache, so
    /// callers must re-measure (e.g. on text, font, or scale change) before
    /// re-solving; a stale extent is solved as given.
    pub content: Size,
}

impl Default for LayoutSpec {
    fn default() -> Self {
        Self {
            width: Measure::default(),
            height: Measure::default(),
            horizontal: Alignment::Stretch,
            vertical: Alignment::Stretch,
            visible: true,
            content: Size::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayoutItem {
    pub id: String,
    pub span: i32,
    pub spec: LayoutSpec,
}

impl LayoutItem {
    #[must_use]
    pub fn content(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            span: 1,
            spec: LayoutSpec::default(),
        }
    }

    #[must_use]
    pub fn fill(id: impl Into<String>) -> Self {
        let spec = LayoutSpec {
            width: Measure::flex(1),
            height: Measure::flex(1),
            ..LayoutSpec::default()
        };
        Self {
            id: id.into(),
            span: 1,
            spec,
        }
    }

    #[must_use]
    pub fn with_span(mut self, span: i32) -> Self {
        self.span = span;
        self
    }

    #[must_use]
    pub fn visible(mut self, visible: bool) -> Self {
        self.spec.visible = visible;
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayoutResult {
    pub id: String,
    pub rect: Rect,
    pub visible: bool,
    /// `rect` clipped to the solved bounds; empty for hidden items. Clipping
    /// is owned here so paint never re-derives it from a possibly stale rect.
    pub clip: Rect,
}

/// Identity of one retained solve: the caller's existing layout generation
/// (for example a document `layout_revision`; this crate keeps no counter of
/// its own) plus every semantic input that can move a box. Paint-only state
/// (colors, hover paint, damage) is not an input here, so a paint-only edit
/// that leaves the generation untouched hits the retained results instead of
/// re-solving the whole list. Text/font/DPI/scroll/resize reach this key only
/// through the caller's generation and the re-measured `content` extents in
/// each item spec, exactly as before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LayoutCacheKey {
    pub generation: u64,
    pub bounds: Rect,
    pub options: LayoutOptions,
    fingerprint: u64,
}

/// Retained results of the last solve, reused while its [`LayoutCacheKey`]
/// matches. Mirrors the document-level layout memo keyed by
/// (`layout_revision`, geometry revision, viewport, scale) in
/// `flamewm-render-core` (`model/document.rs`, `app/render.rs`) at this
/// crate's flat stack/grid scale.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RetainedLayout {
    key: Option<LayoutCacheKey>,
    results: Vec<LayoutResult>,
    /// Last stack solve's `(horizontal, bounds, options)` plus one fingerprint
    /// per item, in item order. `None` after a grid solve or invalidation, so
    /// prefix reuse never crosses layout kinds. The bounds/options half makes
    /// any container change invalidate every retained prefix rect.
    stack_state: Option<(bool, Rect, LayoutOptions)>,
    /// Last grid solve's `(bounds, columns, options, rows)` plus the same
    /// per-item fingerprints. `rows` is the total row count that solve
    /// placed (`row_use.len()` after replaying every item), because
    /// `cell_height = inner_height / rows` is the one quantity through
    /// which a suffix item can move a prefix rect: `cell_width` depends
    /// only on bounds/padding/gap/columns, placement is sequential, and
    /// item measures never resize a cell. `None` after a stack solve or
    /// invalidation, so prefix reuse never crosses layout kinds.
    grid_state: Option<(Rect, i32, LayoutOptions, usize)>,
    item_fingerprints: Vec<u64>,
}

impl RetainedLayout {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            key: None,
            results: Vec::new(),
            stack_state: None,
            grid_state: None,
            item_fingerprints: Vec::new(),
        }
    }

    #[must_use]
    pub fn results(&self) -> &[LayoutResult] {
        &self.results
    }

    /// Drops the retained results; the next solve recomputes unconditionally.
    pub fn invalidate(&mut self) {
        self.key = None;
        self.results.clear();
        self.stack_state = None;
        self.grid_state = None;
        self.item_fingerprints.clear();
    }

    /// Solves `stack` unless a retained result already matches `generation`
    /// and every semantic input; on a hit no solver pass runs and no result
    /// or id allocation happens.
    pub fn solve_stack(
        &mut self,
        generation: u64,
        stack: &Stack,
        bounds: Rect,
        options: LayoutOptions,
    ) -> &[LayoutResult] {
        let key = LayoutCacheKey::stack(generation, stack, bounds, options);
        if self.key != Some(key) {
            self.results = solve_stack(stack, bounds, options);
            self.key = Some(key);
            self.retain_stack_state(stack, bounds, options);
        }
        &self.results
    }

    /// Incremental counterpart of [`Self::solve_stack`]: `changed_from` is the
    /// caller's earliest changed item index. Retained rects for
    /// `items[..changed_from]` are reused in place (no id allocation for them)
    /// and only the suffix is re-placed, when every condition that could move
    /// a prefix rect is proven unchanged: same direction, bounds and options
    /// (so any container resize or option change forces a full solve), equal
    /// per-item fingerprints across the whole prefix (so a wrong
    /// `changed_from` falls back instead of reusing stale rects), main-axis
    /// alignment `Start`/`Stretch` (otherwise the content extent, hence the
    /// starting cursor, depends on the suffix), and no visible main-axis flex
    /// item in the prefix (otherwise the shared flex pool, which the suffix
    /// also feeds, would resize prefix items). Suffix flex distribution still
    /// uses whole-stack totals, exactly as a full solve. Any failed condition
    /// is a full solve, never a partial guess.
    pub fn solve_stack_from(
        &mut self,
        generation: u64,
        stack: &Stack,
        bounds: Rect,
        options: LayoutOptions,
        changed_from: usize,
    ) -> &[LayoutResult] {
        let key = LayoutCacheKey::stack(generation, stack, bounds, options);
        if self.key == Some(key) {
            return &self.results;
        }
        let horizontal = matches!(stack.direction, StackDirection::Horizontal);
        if !self.prefix_reusable(stack, bounds, options, changed_from) {
            self.results = solve_stack(stack, bounds, options);
            self.key = Some(key);
            self.retain_stack_state(stack, bounds, options);
            return &self.results;
        }
        // Re-clip the retained prefix under the current bounds. The guard in
        // `prefix_reusable` already requires identical bounds, so this is
        // idempotent for well-formed retained results; it keeps suffix reuse
        // consistent with a full solve by construction instead of trusting
        // clips computed by an earlier solve path.
        for result in self.results[..changed_from].iter_mut() {
            result.clip = if result.visible {
                clipped(result.rect, bounds)
            } else {
                Rect::default()
            };
        }
        let cursor = self.prefix_cursor(bounds, options, horizontal, changed_from);
        let suffix = solve_linear_from(
            &stack.items,
            bounds,
            horizontal,
            options,
            changed_from,
            cursor,
        );
        self.results.truncate(changed_from);
        self.results.extend(suffix);
        self.item_fingerprints.truncate(changed_from);
        self.item_fingerprints
            .extend(stack.items[changed_from..].iter().map(item_fingerprint));
        self.stack_state = Some((horizontal, bounds, options));
        self.grid_state = None;
        self.key = Some(key);
        &self.results
    }

    fn retain_stack_state(&mut self, stack: &Stack, bounds: Rect, options: LayoutOptions) {
        let horizontal = matches!(stack.direction, StackDirection::Horizontal);
        self.stack_state = Some((horizontal, bounds, options));
        self.grid_state = None;
        self.item_fingerprints = stack.items.iter().map(item_fingerprint).collect();
    }

    fn prefix_reusable(
        &self,
        stack: &Stack,
        bounds: Rect,
        options: LayoutOptions,
        changed_from: usize,
    ) -> bool {
        let horizontal = matches!(stack.direction, StackDirection::Horizontal);
        if self.stack_state != Some((horizontal, bounds, options)) {
            return false;
        }
        if changed_from > stack.items.len()
            || changed_from > self.results.len()
            || self.item_fingerprints.len() != self.results.len()
        {
            return false;
        }
        let main_alignment = pick(horizontal, options.horizontal, options.vertical);
        if !matches!(main_alignment, Alignment::Start | Alignment::Stretch) {
            return false;
        }
        stack.items[..changed_from]
            .iter()
            .enumerate()
            .all(|(index, item)| {
                let measure = pick(horizontal, item.spec.width, item.spec.height);
                item_fingerprint(item) == self.item_fingerprints[index]
                    && !(item.spec.visible && measure.mode == MeasureMode::Flex)
            })
    }

    /// Main-axis cursor just past the last visible prefix rect, or the padded
    /// origin when the prefix has no visible item. Matches the full solver:
    /// hidden items never advance the cursor and every visible item adds one
    /// trailing gap. Only called after [`Self::prefix_reusable`], so stack
    /// origins here need no main-alignment offset.
    fn prefix_cursor(
        &self,
        bounds: Rect,
        options: LayoutOptions,
        horizontal: bool,
        changed_from: usize,
    ) -> i32 {
        let origin = pick(
            horizontal,
            bounds.x.saturating_add(options.padding.left),
            bounds.y.saturating_add(options.padding.top),
        );
        self.results[..changed_from]
            .iter()
            .filter(|result| result.visible)
            .last()
            .map_or(origin, |result| {
                let at = pick(horizontal, result.rect.x, result.rect.y);
                let extent = pick(horizontal, result.rect.width, result.rect.height);
                at.saturating_add(extent).saturating_add(options.gap)
            })
    }

    /// Grid counterpart of [`Self::solve_stack`].
    pub fn solve_grid(
        &mut self,
        generation: u64,
        grid: &Grid,
        bounds: Rect,
        columns: i32,
        options: LayoutOptions,
    ) -> &[LayoutResult] {
        let key = LayoutCacheKey::grid(generation, grid, bounds, columns, options);
        if self.key != Some(key) {
            // Compute the row count once: it is both the solver's `cell_height`
            // input and the retained state's suffix-coupling guard.
            let rows = grid_rows(&grid.items, columns);
            self.results = if columns <= 0 {
                Vec::new()
            } else {
                solve_grid_from(&grid.items, bounds, columns, options, 0, rows, vec![0_i32])
            };
            self.key = Some(key);
            self.retain_grid_state(grid, bounds, columns, options, rows);
        }
        &self.results
    }

    /// Incremental counterpart of [`Self::solve_grid`]: `changed_from` is
    /// the caller's earliest changed item index. Retained rects for
    /// `items[..changed_from]` are reused in place (no id allocation for
    /// them) and only the suffix is re-placed, when every condition that
    /// could move a prefix rect is proven unchanged. Unlike a stack these
    /// conditions are grid-specific, and they are the only ones needed:
    /// this solver has no flex/auto track sizing — `cell_width` is a fixed
    /// function of bounds, padding, gap and columns, placement of an item
    /// depends only on earlier items (`span`/`visible`), and item measures
    /// only size a box inside its cell, never the cell. The one coupling
    /// from suffix to prefix is `cell_height = inner_height / rows`, where
    /// `rows` counts every placed item, so reuse additionally requires the
    /// new total row count to equal the retained one. Guards: same
    /// bounds, columns and options (any container change forces a full
    /// solve), `columns > 0`, equal per-item fingerprints across the whole
    /// prefix (so a wrong `changed_from` falls back instead of reusing
    /// stale rects), and equal total rows. A suffix edit that changes
    /// spans without changing the row count is therefore safe; one that
    /// adds or drops a row falls back to a full solve, never a guess.
    pub fn solve_grid_from(
        &mut self,
        generation: u64,
        grid: &Grid,
        bounds: Rect,
        columns: i32,
        options: LayoutOptions,
        changed_from: usize,
    ) -> &[LayoutResult] {
        let key = LayoutCacheKey::grid(generation, grid, bounds, columns, options);
        if self.key == Some(key) {
            return &self.results;
        }
        let Some(row_use) = self.grid_prefix_reusable(grid, bounds, columns, options, changed_from)
        else {
            return self.solve_grid(generation, grid, bounds, columns, options);
        };
        // `grid_prefix_reusable` already returns `None` when `grid_state`
        // is `None`, and nothing above mutates it, so this cannot miss;
        // fall back to a full solve instead of panicking if that guard
        // ever changes.
        let Some((_, _, _, rows)) = self.grid_state else {
            return self.solve_grid(generation, grid, bounds, columns, options);
        };
        // Re-clip the retained prefix under the current bounds, as in
        // `solve_stack_from`; identical bounds make this idempotent.
        for result in self.results[..changed_from].iter_mut() {
            result.clip = if result.visible {
                clipped(result.rect, bounds)
            } else {
                Rect::default()
            };
        }
        let suffix = solve_grid_from(
            &grid.items,
            bounds,
            columns,
            options,
            changed_from,
            rows,
            row_use,
        );
        self.results.truncate(changed_from);
        self.results.extend(suffix);
        self.item_fingerprints.truncate(changed_from);
        self.item_fingerprints
            .extend(grid.items[changed_from..].iter().map(item_fingerprint));
        self.key = Some(key);
        &self.results
    }

    fn retain_grid_state(
        &mut self,
        grid: &Grid,
        bounds: Rect,
        columns: i32,
        options: LayoutOptions,
        rows: usize,
    ) {
        self.stack_state = None;
        self.grid_state = Some((bounds, columns, options, rows));
        self.item_fingerprints = grid.items.iter().map(item_fingerprint).collect();
    }

    /// Returns the placement state after `items[..changed_from]` when the
    /// retained prefix can be reused, or `None` when a full solve is needed.
    /// The row-count guard and the prefix replay share one pass: the same
    /// `next_placement` sequence that yields the total row count snapshots
    /// `row_use` at `changed_from`.
    fn grid_prefix_reusable(
        &self,
        grid: &Grid,
        bounds: Rect,
        columns: i32,
        options: LayoutOptions,
        changed_from: usize,
    ) -> Option<Vec<i32>> {
        if columns <= 0 {
            return None;
        }
        let Some((state_bounds, state_columns, state_options, rows)) = self.grid_state else {
            return None;
        };
        if (state_bounds, state_columns, state_options) != (bounds, columns, options) {
            return None;
        }
        if changed_from > grid.items.len()
            || changed_from > self.results.len()
            || self.item_fingerprints.len() != self.results.len()
        {
            return None;
        }
        let mut row_use = vec![0_i32];
        let mut prefix = None;
        for (index, item) in grid.items.iter().enumerate() {
            if index == changed_from {
                prefix = Some(row_use.clone());
            }
            next_placement(item, columns, &mut row_use);
        }
        if row_use.len() != rows {
            return None;
        }
        let prefix = prefix.unwrap_or(row_use);
        grid.items[..changed_from]
            .iter()
            .enumerate()
            .all(|(index, item)| item_fingerprint(item) == self.item_fingerprints[index])
            .then_some(prefix)
    }
}

impl LayoutCacheKey {
    #[must_use]
    pub fn stack(generation: u64, stack: &Stack, bounds: Rect, options: LayoutOptions) -> Self {
        let mut hasher = DefaultHasher::new();
        seed(&mut hasher, options, bounds);
        match stack.direction {
            StackDirection::Vertical => 0_u8.hash(&mut hasher),
            StackDirection::Horizontal => 1_u8.hash(&mut hasher),
        }
        hash_items(&mut hasher, &stack.items);
        Self {
            generation,
            bounds,
            options,
            fingerprint: hasher.finish(),
        }
    }

    #[must_use]
    pub fn grid(
        generation: u64,
        grid: &Grid,
        bounds: Rect,
        columns: i32,
        options: LayoutOptions,
    ) -> Self {
        let mut hasher = DefaultHasher::new();
        seed(&mut hasher, options, bounds);
        columns.hash(&mut hasher);
        hash_items(&mut hasher, &grid.items);
        Self {
            generation,
            bounds,
            options,
            fingerprint: hasher.finish(),
        }
    }
}

fn seed(hasher: &mut DefaultHasher, options: LayoutOptions, bounds: Rect) {
    bounds.hash(hasher);
    options.gap.hash(hasher);
    options.padding.hash(hasher);
    align_tag(options.horizontal).hash(hasher);
    align_tag(options.vertical).hash(hasher);
}

fn hash_items(hasher: &mut DefaultHasher, items: &[LayoutItem]) {
    items.len().hash(hasher);
    for item in items {
        item.id.hash(hasher);
        item.span.hash(hasher);
        let spec = &item.spec;
        hash_measure(hasher, spec.width);
        hash_measure(hasher, spec.height);
        align_tag(spec.horizontal).hash(hasher);
        align_tag(spec.vertical).hash(hasher);
        spec.visible.hash(hasher);
        spec.content.hash(hasher);
    }
}

/// Standalone fingerprint of one item's semantic inputs, mirroring
/// [`hash_items`] field-for-field so prefix equality means the same thing in
/// both places.
fn item_fingerprint(item: &LayoutItem) -> u64 {
    let mut hasher = DefaultHasher::new();
    item.id.hash(&mut hasher);
    item.span.hash(&mut hasher);
    let spec = &item.spec;
    hash_measure(&mut hasher, spec.width);
    hash_measure(&mut hasher, spec.height);
    align_tag(spec.horizontal).hash(&mut hasher);
    align_tag(spec.vertical).hash(&mut hasher);
    spec.visible.hash(&mut hasher);
    spec.content.hash(&mut hasher);
    hasher.finish()
}

fn hash_measure(hasher: &mut DefaultHasher, measure: Measure) {
    match measure.mode {
        MeasureMode::Fixed => 0_u8.hash(hasher),
        MeasureMode::Content => 1_u8.hash(hasher),
        MeasureMode::Flex => 2_u8.hash(hasher),
    }
    measure.value.hash(hasher);
    measure.minimum.hash(hasher);
    measure.maximum.hash(hasher);
}

/// Discriminant tag for the fieldless `Alignment` enum.
fn align_tag(alignment: Alignment) -> u8 {
    match alignment {
        Alignment::Start => 0,
        Alignment::Center => 1,
        Alignment::End => 2,
        Alignment::Stretch => 3,
    }
}

/// Rect clipped to `bounds`, or an empty rect when there is no overlap.
///
/// Saturated locally rather than delegating to `Rect::intersection`: that
/// helper computes `x + width` unchecked, which panics (debug) or wraps
/// (release) for a rect/bounds pair near `i32::MAX`, turning a visible
/// far-edge overflow into a panic or a wrongly empty clip. Degenerate
/// inputs — a negative or zero extent on either rect (zero-size container,
/// negative size reaching the solver) — have no area to show, so they clip
/// empty instead of yielding a non-positive or inverted extent. All inputs
/// here are `i32`, so no NaN case exists at this boundary.
fn clipped(rect: Rect, bounds: Rect) -> Rect {
    if rect.width <= 0 || rect.height <= 0 || bounds.width <= 0 || bounds.height <= 0 {
        return Rect::default();
    }
    let x = rect.x.max(bounds.x);
    let y = rect.y.max(bounds.y);
    let right = rect
        .x
        .saturating_add(rect.width)
        .min(bounds.x.saturating_add(bounds.width));
    let bottom = rect
        .y
        .saturating_add(rect.height)
        .min(bounds.y.saturating_add(bounds.height));
    let width = right.saturating_sub(x);
    let height = bottom.saturating_sub(y);
    if width <= 0 || height <= 0 {
        Rect::default()
    } else {
        Rect::new(x, y, width, height)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LayoutOptions {
    pub gap: i32,
    pub padding: Insets,
    pub horizontal: Alignment,
    pub vertical: Alignment,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum StackDirection {
    #[default]
    Vertical,
    Horizontal,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Stack {
    pub direction: StackDirection,
    pub items: Vec<LayoutItem>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Grid {
    pub items: Vec<LayoutItem>,
}

#[must_use]
pub fn solve_stack(stack: &Stack, bounds: Rect, options: LayoutOptions) -> Vec<LayoutResult> {
    solve_linear(
        &stack.items,
        bounds,
        matches!(stack.direction, StackDirection::Horizontal),
        options,
    )
}

#[must_use]
pub fn solve_grid(
    grid: &Grid,
    bounds: Rect,
    columns: i32,
    options: LayoutOptions,
) -> Vec<LayoutResult> {
    if columns <= 0 {
        return Vec::new();
    }
    let rows = grid_rows(&grid.items, columns);
    solve_grid_from(&grid.items, bounds, columns, options, 0, rows, vec![0_i32])
}

/// Total rows placed by `items` (at least 1), replaying the pure
/// placement without allocating results or ids. This is the count behind
/// `cell_height`, so it is the whole suffix-to-prefix coupling in a grid.
fn grid_rows(items: &[LayoutItem], columns: i32) -> usize {
    let mut row_use = vec![0_i32];
    for item in items {
        next_placement(item, columns, &mut row_use);
    }
    row_use.len()
}

/// `solve_grid` restricted to placing `items[from..]`, given the total
/// row count `rows` over every item and the placement state after the
/// first `from` items. `cell_height` is derived from `rows` exactly as a
/// full solve derives it, so suffix rects match a full solve.
fn solve_grid_from(
    items: &[LayoutItem],
    bounds: Rect,
    columns: i32,
    options: LayoutOptions,
    from: usize,
    rows: usize,
    mut row_use: Vec<i32>,
) -> Vec<LayoutResult> {
    let inner_width = bounds
        .width
        .saturating_sub(options.padding.left)
        .saturating_sub(options.padding.right)
        .max(0);
    let inner_height = bounds
        .height
        .saturating_sub(options.padding.top)
        .saturating_sub(options.padding.bottom)
        .max(0);
    let cell_width =
        (inner_width.saturating_sub((columns - 1).saturating_mul(options.gap)) / columns).max(0);
    let rows = i32::try_from(rows).unwrap_or(i32::MAX);
    let cell_height = if rows == 0 {
        0
    } else {
        (inner_height.saturating_sub((rows - 1).saturating_mul(options.gap)) / rows).max(0)
    };

    let mut result = Vec::with_capacity(items.len() - from);
    for item in &items[from..] {
        let Some((row, column)) = next_placement(item, columns, &mut row_use) else {
            result.push(LayoutResult {
                id: item.id.clone(),
                rect: Rect::default(),
                visible: false,
                clip: Rect::default(),
            });
            continue;
        };
        let span = item.span.max(1).min(columns - column);
        let cell_x = bounds
            .x
            .saturating_add(options.padding.left)
            .saturating_add(column.saturating_mul(cell_width.saturating_add(options.gap)));
        let cell_y = bounds
            .y
            .saturating_add(options.padding.top)
            .saturating_add(row.saturating_mul(cell_height.saturating_add(options.gap)));
        let cell_extent = cell_width
            .saturating_mul(span)
            .saturating_add(options.gap.saturating_mul(span - 1));
        let horizontal = resolve_alignment(options.horizontal, item.spec.horizontal);
        let vertical = resolve_alignment(options.vertical, item.spec.vertical);
        let width = if horizontal == Alignment::Stretch {
            cell_extent
        } else {
            clamp_measure(basis(item, true), item.spec.width)
        };
        let height = if vertical == Alignment::Stretch {
            cell_height
        } else {
            clamp_measure(basis(item, false), item.spec.height)
        };
        let rect = Rect::new(
            cell_x.saturating_add(aligned_offset(cell_extent, width, horizontal)),
            cell_y.saturating_add(aligned_offset(cell_height, height, vertical)),
            width,
            height,
        );
        result.push(LayoutResult {
            id: item.id.clone(),
            rect,
            visible: true,
            clip: clipped(rect, bounds),
        });
    }
    result
}

/// Advances `row_use` by one item and returns its `(row, column)`, or
/// `None` for a hidden item. Pure in the item sequence, so replaying it
/// from a fresh `row_use` reproduces the same placements.
fn next_placement(item: &LayoutItem, columns: i32, row_use: &mut Vec<i32>) -> Option<(i32, i32)> {
    if !item.spec.visible {
        return None;
    }
    let span = item.span.max(1).min(columns);
    let mut row = row_use.len() - 1;
    // span <= columns, so `columns - span` is exact; a saturating sum would accept a full row.
    while row_use[row] > columns - span {
        row += 1;
        if row == row_use.len() {
            row_use.push(0);
        }
    }
    let column = row_use[row];
    row_use[row] += span;
    Some((i32::try_from(row).unwrap_or(i32::MAX), column))
}

fn solve_linear(
    items: &[LayoutItem],
    bounds: Rect,
    horizontal: bool,
    options: LayoutOptions,
) -> Vec<LayoutResult> {
    solve_linear_from(items, bounds, horizontal, options, 0, None)
}

/// `solve_linear` restricted to placing `items[from..]`: whole-stack totals
/// (flex pool, used extent) are still computed over every item, so suffix
/// flex sizes match a full solve, while `items[..from]` produce no results
/// and the placement cursor starts at `cursor_override` (the retained prefix
/// end) instead of the aligned origin.
fn solve_linear_from(
    items: &[LayoutItem],
    bounds: Rect,
    horizontal: bool,
    options: LayoutOptions,
    from: usize,
    cursor_override: Option<i32>,
) -> Vec<LayoutResult> {
    let origin = pick(
        horizontal,
        bounds.x.saturating_add(options.padding.left),
        bounds.y.saturating_add(options.padding.top),
    );
    let cross_origin = pick(
        horizontal,
        bounds.y.saturating_add(options.padding.top),
        bounds.x.saturating_add(options.padding.left),
    );
    let inner_width = bounds
        .width
        .saturating_sub(options.padding.left)
        .saturating_sub(options.padding.right);
    let inner_height = bounds
        .height
        .saturating_sub(options.padding.top)
        .saturating_sub(options.padding.bottom);
    let available = pick(horizontal, inner_width, inner_height).max(0);
    let cross = pick(horizontal, inner_height, inner_width).max(0);

    let mut sizes = vec![0_i32; items.len()];
    let mut used: i32 = 0;
    let mut flex_weight: i32 = 0;
    let mut visible_count: i32 = 0;
    for (index, item) in items.iter().enumerate() {
        if !item.spec.visible {
            continue;
        }
        sizes[index] = basis(item, horizontal);
        used = used.saturating_add(sizes[index]);
        let measure = pick(horizontal, item.spec.width, item.spec.height);
        if measure.mode == MeasureMode::Flex {
            flex_weight = flex_weight.saturating_add(measure.value.max(1));
        }
        visible_count += 1;
    }
    used = used.saturating_add((visible_count - 1).max(0).saturating_mul(options.gap));
    let extra = available.saturating_sub(used);
    let grew = extra > 0 && flex_weight > 0;
    if grew {
        for (index, item) in items.iter().enumerate() {
            if !item.spec.visible {
                continue;
            }
            let measure = pick(horizontal, item.spec.width, item.spec.height);
            if measure.mode == MeasureMode::Flex {
                // Widened: `extra * weight` can exceed i32 before the division by the weight sum.
                let part =
                    i64::from(extra) * i64::from(measure.value.max(1)) / i64::from(flex_weight);
                let part = i32::try_from(part).unwrap_or(i32::MAX);
                sizes[index] = clamp_measure(sizes[index].saturating_add(part), measure);
            }
        }
    }

    // `used` already is the visible extent plus gaps; only a flex distribution changes it.
    let content_extent = if grew {
        sizes
            .iter()
            .zip(items)
            .filter(|(_, item)| item.spec.visible)
            .fold(0_i32, |sum, (size, _)| sum.saturating_add(*size))
            .saturating_add((visible_count - 1).max(0).saturating_mul(options.gap))
    } else {
        used
    };
    let main_alignment = pick(horizontal, options.horizontal, options.vertical);
    let mut cursor = cursor_override.unwrap_or_else(|| {
        origin.saturating_add(aligned_offset(available, content_extent, main_alignment))
    });
    let mut result = Vec::with_capacity(items.len() - from);

    for (index, item) in items.iter().enumerate().skip(from) {
        if !item.spec.visible {
            result.push(LayoutResult {
                id: item.id.clone(),
                rect: Rect::default(),
                visible: false,
                clip: Rect::default(),
            });
            continue;
        }
        let cross_measure = pick(horizontal, item.spec.height, item.spec.width);
        let option_alignment = pick(horizontal, options.vertical, options.horizontal);
        let item_alignment = pick(horizontal, item.spec.vertical, item.spec.horizontal);
        let cross_alignment = resolve_alignment(option_alignment, item_alignment);
        let mut cross_size =
            if cross_measure.mode == MeasureMode::Flex || cross_alignment == Alignment::Stretch {
                cross
            } else {
                basis(item, !horizontal)
            };
        cross_size = clamp_measure(cross_size, cross_measure);
        if cross_alignment == Alignment::Stretch {
            cross_size = clamp_measure(cross, cross_measure);
        }
        let offset = aligned_offset(cross, cross_size, cross_alignment);
        let cross_at = cross_origin.saturating_add(offset);
        let rect = if horizontal {
            Rect::new(cursor, cross_at, sizes[index], cross_size)
        } else {
            Rect::new(cross_at, cursor, cross_size, sizes[index])
        };
        result.push(LayoutResult {
            id: item.id.clone(),
            rect,
            visible: true,
            clip: clipped(rect, bounds),
        });
        cursor = cursor.saturating_add(sizes[index].saturating_add(options.gap));
    }
    result
}

fn pick<T>(horizontal: bool, horizontal_value: T, vertical_value: T) -> T {
    if horizontal {
        horizontal_value
    } else {
        vertical_value
    }
}

/// Item alignment applies unless the container sets an explicit alignment.
fn resolve_alignment(container: Alignment, item: Alignment) -> Alignment {
    if container == Alignment::Stretch {
        item
    } else {
        container
    }
}

fn basis(item: &LayoutItem, horizontal: bool) -> i32 {
    let measure = pick(horizontal, item.spec.width, item.spec.height);
    let content = pick(
        horizontal,
        item.spec.content.width,
        item.spec.content.height,
    );
    match measure.mode {
        MeasureMode::Fixed | MeasureMode::Flex => clamp_measure(measure.value, measure),
        MeasureMode::Content => clamp_measure(content, measure),
    }
}

fn clamp_measure(value: i32, measure: Measure) -> i32 {
    let value = value.max(measure.minimum);
    measure
        .maximum
        .map_or(value, |maximum| value.min(maximum))
        .max(0)
}

fn aligned_offset(available: i32, size: i32, alignment: Alignment) -> i32 {
    match alignment {
        Alignment::Center => available.saturating_sub(size) / 2,
        Alignment::End => available.saturating_sub(size),
        Alignment::Start | Alignment::Stretch => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn horizontal_flex_consumes_remaining_width() {
        let mut stack = Stack {
            direction: StackDirection::Horizontal,
            items: Vec::new(),
        };
        let mut fixed = LayoutItem::content("fixed");
        fixed.spec.width = Measure::fixed(40);
        fixed.spec.height = Measure::fixed(20);
        let mut flex = LayoutItem::fill("flex");
        flex.spec.height = Measure::fixed(20);
        stack.items.extend([fixed, flex]);
        let result = solve_stack(&stack, Rect::new(0, 0, 100, 20), LayoutOptions::default());
        assert_eq!(result[0].rect.width, 40);
        assert_eq!(result[1].rect.width, 60);
    }

    #[test]
    fn hidden_items_do_not_consume_gap_or_extent() {
        let stack = Stack {
            direction: StackDirection::Horizontal,
            items: vec![
                LayoutItem::fill("one"),
                LayoutItem::fill("two").visible(false),
            ],
        };
        let options = LayoutOptions {
            gap: 8,
            ..LayoutOptions::default()
        };
        let result = solve_stack(&stack, Rect::new(0, 0, 100, 20), options);
        assert_eq!(result[0].rect.width, 100);
        assert!(!result[1].visible);
    }

    #[test]
    fn grid_span_wraps_following_item_instead_of_overlapping() {
        let grid = Grid {
            items: vec![
                LayoutItem::content("a").with_span(4),
                LayoutItem::content("b"),
            ],
        };
        let result = solve_grid(&grid, Rect::new(0, 0, 100, 50), 2, LayoutOptions::default());
        assert_eq!(result[0].rect.width, 100);
        assert_eq!(result[1].rect.x, 0);
        assert!(result[1].rect.y > result[0].rect.y);
    }

    #[test]
    fn hidden_grid_items_do_not_consume_cells() {
        let grid = Grid {
            items: vec![
                LayoutItem::content("hidden").visible(false),
                LayoutItem::content("shown"),
            ],
        };
        let result = solve_grid(&grid, Rect::new(0, 0, 100, 40), 2, LayoutOptions::default());
        assert!(!result[0].visible);
        assert_eq!(result[1].rect.x, 0);
    }

    /// Malformed or huge geometry must never panic (debug builds trap i32 overflow).
    #[test]
    fn huge_grid_inputs_saturate_instead_of_overflowing() {
        let grid = Grid {
            items: vec![
                LayoutItem::content("a").with_span(i32::MAX),
                LayoutItem::fill("b"),
                LayoutItem::content("c").with_span(-4),
            ],
        };
        let options = LayoutOptions {
            gap: i32::MAX,
            padding: Insets::all(i32::MAX),
            ..LayoutOptions::default()
        };
        let result = solve_grid(
            &grid,
            Rect::new(i32::MIN, i32::MAX, i32::MAX, i32::MAX),
            3,
            options,
        );
        assert_eq!(result.len(), 3);
        assert!(
            result
                .iter()
                .all(|entry| entry.rect.width >= 0 && entry.rect.height >= 0)
        );
        let result = solve_grid(
            &grid,
            Rect::new(0, 0, i32::MAX, i32::MAX),
            i32::MAX,
            options,
        );
        assert!(
            result
                .iter()
                .all(|entry| entry.rect.width >= 0 && entry.rect.height >= 0)
        );
    }

    #[test]
    fn huge_linear_inputs_saturate_instead_of_overflowing() {
        let flex = |id: &str, weight: i32| LayoutItem {
            id: id.to_string(),
            span: 1,
            spec: LayoutSpec {
                width: Measure::flex(weight),
                height: Measure::flex(weight),
                ..LayoutSpec::default()
            },
        };
        let fixed = LayoutItem {
            id: "fixed".to_string(),
            span: 1,
            spec: LayoutSpec {
                width: Measure::fixed(i32::MAX),
                height: Measure::fixed(i32::MAX),
                ..LayoutSpec::default()
            },
        };
        let stack = Stack {
            direction: StackDirection::Horizontal,
            items: vec![
                fixed,
                flex("a", i32::MAX),
                flex("b", i32::MAX),
                flex("c", 1),
            ],
        };
        let options = LayoutOptions {
            gap: i32::MAX,
            padding: Insets::all(1),
            ..LayoutOptions::default()
        };
        let result = solve_stack(
            &stack,
            Rect::new(i32::MIN, i32::MIN, i32::MAX, i32::MAX),
            options,
        );
        assert_eq!(result.len(), 4);
        assert!(
            result
                .iter()
                .all(|entry| entry.rect.width >= 0 && entry.rect.height >= 0)
        );
    }

    /// A flex share is `extra * weight / total`; the product must be exact past i32. Basis is the
    /// weight itself, so `extra` is what the two weights leave: `2e9 - (1 + 1e9) = 999_999_999`.
    #[test]
    fn flex_share_is_exact_when_product_exceeds_i32() {
        let flex = |id: &str, weight: i32| LayoutItem {
            id: id.to_string(),
            span: 1,
            spec: LayoutSpec {
                width: Measure::flex(weight),
                height: Measure::flex(1),
                ..LayoutSpec::default()
            },
        };
        let stack = Stack {
            direction: StackDirection::Horizontal,
            items: vec![flex("a", 1), flex("b", 1_000_000_000)],
        };
        let result = solve_stack(
            &stack,
            Rect::new(0, 0, 2_000_000_000, 10),
            LayoutOptions::default(),
        );
        // a = 1 + 999_999_999 * 1 / 1_000_000_001 = 1; b = 1e9 + 999_999_999 * 1e9 / 1_000_000_001.
        assert_eq!(result[0].rect.width, 1);
        assert_eq!(result[1].rect.x, 1);
        assert_eq!(result[1].rect.width, 1_999_999_998);
    }
}
