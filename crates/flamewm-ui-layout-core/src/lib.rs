//! Renderer-neutral stack/grid/form layout solver ported from the native Flame UI layer.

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
    let columns_width = inner_width
        .saturating_sub((columns - 1).saturating_mul(options.gap))
        .max(0);
    // The left edge of column `column` before its gaps. Each edge is floored from the total, so the
    // columns sum to exactly `columns_width` and the last one ends on the grid's right edge.
    let column_edge = |column: i32| {
        // Widened: `width * column` is computed in i64 before the division by the column count.
        let edge = i64::from(columns_width) * i64::from(column) / i64::from(columns);
        i32::try_from(edge).unwrap_or(i32::MAX)
    };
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
            .saturating_add(column_edge(column))
            .saturating_add(column.saturating_mul(options.gap));
        let cell_y = bounds
            .y
            .saturating_add(options.padding.top)
            .saturating_add(row.saturating_mul(cell_height.saturating_add(options.gap)));
        let cell_extent = column_edge(column.saturating_add(span))
            .saturating_sub(column_edge(column))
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
        // Cumulative rounding: an item's share is the difference of two floors, so the shares sum to
        // exactly `extra` and no pixel is lost at the trailing edge.
        // Widened: `extra * weight` can exceed i32 before the division by the weight sum.
        let share = |weight_so_far: i64| i64::from(extra) * weight_so_far / i64::from(flex_weight);
        let mut weight_so_far: i64 = 0;
        for (index, item) in items.iter().enumerate() {
            if !item.spec.visible {
                continue;
            }
            let measure = pick(horizontal, item.spec.width, item.spec.height);
            if measure.mode == MeasureMode::Flex {
                let before = share(weight_so_far);
                weight_so_far += i64::from(measure.value.max(1));
                let part = i32::try_from(share(weight_so_far) - before).unwrap_or(i32::MAX);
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
        // Flex and stretched items fill the cross axis; the rest take their basis. `basis` already
        // clamps to the cross measure, so one clamp covers both branches.
        let cross_size =
            if cross_measure.mode == MeasureMode::Flex || cross_alignment == Alignment::Stretch {
                cross
            } else {
                basis(item, !horizontal)
            };
        let cross_size = clamp_measure(cross_size, cross_measure);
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
    /// A centred content item on the cross axis takes its content width clamped to its own
    /// measure, then sits centred in the container's cross extent.
    #[test]
    fn cross_axis_content_item_is_clamped_then_centred() {
        let mut item = LayoutItem::content("a");
        item.spec.width = Measure {
            mode: MeasureMode::Content,
            value: 0,
            minimum: 30,
            maximum: Some(50),
        };
        item.spec.horizontal = Alignment::Center;
        item.spec.content = Size {
            width: 80,
            height: 10,
        };
        let stack = Stack {
            direction: StackDirection::Vertical,
            items: vec![item],
        };
        let result = solve_stack(&stack, Rect::new(0, 0, 100, 100), LayoutOptions::default());
        assert_eq!(result[0].rect.width, 50);
        assert_eq!(result[0].rect.x, 25);
    }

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
        // a = 1 + floor(999_999_999 * 1 / 1_000_000_001) = 1. b takes the rest of the extra, so it ends
        // on the container's right edge: 1e9 + 999_999_999 = 1_999_999_999, and 1 + 1_999_999_999 = 2e9.
        assert_eq!(result[0].rect.width, 1);
        assert_eq!(result[1].rect.x, 1);
        assert_eq!(result[1].rect.width, 1_999_999_999);
    }

    #[test]
    fn flex_shares_leave_no_pixel_at_the_trailing_edge() {
        let stack = Stack {
            direction: StackDirection::Horizontal,
            items: vec![
                LayoutItem::fill("a"),
                LayoutItem::fill("b"),
                LayoutItem::fill("c"),
            ],
        };
        let result = solve_stack(&stack, Rect::new(0, 0, 100, 20), LayoutOptions::default());
        let last = result[2].rect;
        assert_eq!(last.x + last.width, 100);
    }

    #[test]
    fn grid_columns_reach_the_right_edge_without_gaps() {
        let grid = Grid {
            items: vec![
                LayoutItem::content("a"),
                LayoutItem::content("b"),
                LayoutItem::content("c"),
            ],
        };
        let result = solve_grid(
            &grid,
            Rect::new(0, 0, 1000, 50),
            3,
            LayoutOptions::default(),
        );
        let last = result[2].rect;
        assert_eq!(last.x + last.width, 1000);
    }
}
