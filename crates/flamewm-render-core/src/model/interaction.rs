use super::*;

/// Retained scroll offset for one scrollable node.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScrollState {
    pub offset_x: f32,
    pub offset_y: f32,
}

impl ScrollState {
    /// Clamps each axis into `[0, max]`. `NaN` offsets or limits count as 0 (`f32::clamp` would pass
    /// `NaN` through); an infinite limit is capped at `f32::MAX` so the offset stays finite.
    #[must_use]
    pub fn clamped(self, max_x: f32, max_y: f32) -> Self {
        fn axis(offset: f32, max: f32) -> f32 {
            let offset = if offset.is_nan() { 0.0 } else { offset };
            let max = if max.is_nan() {
                0.0
            } else {
                max.clamp(0.0, f32::MAX)
            };
            offset.clamp(0.0, max)
        }
        Self {
            offset_x: axis(self.offset_x, max_x),
            offset_y: axis(self.offset_y, max_y),
        }
    }
}

/// Maximum disjoint damage rectangles retained before the set collapses to one bounding rect.
pub const DAMAGE_REGION_CAP: usize = 8;

/// Two rects that overlap or share an edge can be one rect without losing coverage.
fn overlaps_or_touches(a: Rect, b: Rect) -> bool {
    a.x <= b.x + b.width.max(0.0)
        && b.x <= a.x + a.width.max(0.0)
        && a.y <= b.y + b.height.max(0.0)
        && b.y <= a.y + a.height.max(0.0)
}

/// Conservative union of two rects, rounded outward by construction (inputs are whole pixels).
fn bounding_rect(a: Rect, b: Rect) -> Rect {
    let x0 = a.x.min(b.x);
    let y0 = a.y.min(b.y);
    let x1 = (a.x + a.width.max(0.0)).max(b.x + b.width.max(0.0));
    let y1 = (a.y + a.height.max(0.0)).max(b.y + b.height.max(0.0));
    Rect {
        x: x0,
        y: y0,
        width: (x1 - x0).max(0.0),
        height: (y1 - y0).max(0.0),
    }
}

/// A bounded set of disjoint whole-pixel damage rectangles. Keeping the parts separate avoids
/// promoting two distant small changes to `Full` merely because their bounding box is large.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DamageRegions {
    rects: [Rect; DAMAGE_REGION_CAP],
    len: usize,
}

impl DamageRegions {
    /// Coalesces overlapping or edge-touching rects, drops empty ones, and returns `None` when
    /// more than `DAMAGE_REGION_CAP` disjoint rects remain (the caller must then bound them).
    #[must_use]
    pub fn new(rects: &[Rect]) -> Option<Self> {
        let mut set = Self {
            rects: [Rect::default(); DAMAGE_REGION_CAP],
            len: 0,
        };
        for &rect in rects {
            if rect.width <= 0.0 || rect.height <= 0.0 {
                continue;
            }
            set.push(rect)?;
        }
        (set.len > 0).then_some(set)
    }

    fn push(&mut self, rect: Rect) -> Option<()> {
        let mut merged = rect;
        // A merge can make the enlarged rect overlap an earlier entry, so restart the scan.
        let mut i = 0;
        while i < self.len {
            if overlaps_or_touches(merged, self.rects[i]) {
                merged = bounding_rect(merged, self.rects[i]);
                self.rects[i] = self.rects[self.len - 1];
                self.len -= 1;
                i = 0;
            } else {
                i += 1;
            }
        }
        if self.len == DAMAGE_REGION_CAP {
            return None;
        }
        self.rects[self.len] = merged;
        self.len += 1;
        Some(())
    }

    #[must_use]
    pub fn as_slice(&self) -> &[Rect] {
        &self.rects[..self.len]
    }

    #[must_use]
    pub fn bounding_rect(self) -> Rect {
        let mut rects = self.rects[..self.len].iter().copied();
        let Some(first) = rects.next() else {
            return Rect::default();
        };
        rects.fold(first, bounding_rect)
    }

    /// Rects are disjoint after construction, so the sum is exact coverage (no double count).
    #[must_use]
    pub fn total_area(self) -> f32 {
        self.rects[..self.len]
            .iter()
            .map(|rect| rect.width.max(0.0) * rect.height.max(0.0))
            .sum()
    }
}

/// Damage for one surface frame: None skips redraw, Region is a bounding-box repaint, Regions
/// keeps bounded disjoint boxes separate, Full rebuilds layout+paint. Merge preserves coverage.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum SurfaceDamage {
    #[default]
    None,
    Region(Rect),
    Regions(DamageRegions),
    Full,
}

impl SurfaceDamage {
    #[must_use]
    pub fn is_empty(self) -> bool {
        matches!(self, Self::None)
    }

    /// Single bounding rect for consumers that only support one clip, `None` for None/Full.
    #[must_use]
    pub fn bounding_rect(self) -> Option<Rect> {
        match self {
            Self::None | Self::Full => None,
            Self::Region(rect) => Some(rect),
            Self::Regions(regions) => Some(regions.bounding_rect()),
        }
    }

    #[must_use]
    pub fn merge(self, other: Self) -> Self {
        match (self, other) {
            (Self::None, b) => b,
            (a, Self::None) => a,
            (Self::Full, _) | (_, Self::Full) => Self::Full,
            (Self::Region(a), Self::Region(b)) => {
                if overlaps_or_touches(a, b) {
                    Self::Region(bounding_rect(a, b))
                } else {
                    DamageRegions::new(&[a, b])
                        .map_or_else(|| Self::Region(bounding_rect(a, b)), Self::Regions)
                }
            }
            (Self::Region(rect), Self::Regions(set)) | (Self::Regions(set), Self::Region(rect)) => {
                let mut set = set;
                match set.push(rect) {
                    Some(()) => Self::Regions(set),
                    None => Self::Region(bounding_rect(set.bounding_rect(), rect)),
                }
            }
            (Self::Regions(a), Self::Regions(b)) => {
                let mut set = a;
                for &rect in b.as_slice() {
                    if set.push(rect).is_none() {
                        return Self::Region(bounding_rect(a.bounding_rect(), b.bounding_rect()));
                    }
                }
                Self::Regions(set)
            }
        }
    }
}

/// Semantic scroll delta (Button4/5, wheel, thumb drag all funnel here).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScrollDelta {
    pub dx: f32,
    pub dy: f32,
}

/// Viewport/content geometry for one scrollable node.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScrollMetrics {
    pub viewport: Rect,
    pub content: Rect,
    pub max_x: f32,
    pub max_y: f32,
    pub thumb_x: Rect,
    pub thumb_y: Rect,
}

impl ScrollMetrics {
    /// Overlay track strip along the bottom edge; the same rect paint emits.
    #[must_use]
    pub fn track_x(&self) -> Rect {
        Rect {
            x: self.viewport.x,
            y: self.viewport.y + self.viewport.height - 8.0,
            width: self.viewport.width,
            height: 8.0,
        }
    }

    /// Overlay track strip along the right edge; the same rect paint emits.
    #[must_use]
    pub fn track_y(&self) -> Rect {
        Rect {
            x: self.viewport.x + self.viewport.width - 8.0,
            y: self.viewport.y,
            width: 8.0,
            height: self.viewport.height,
        }
    }
}

impl RuntimeDocument {
    /// Damage bookkeeping: merge coverage (max), take clears the latch.
    pub fn mark_dirty(&mut self, damage: SurfaceDamage) {
        self.pending_damage = self.pending_damage.merge(damage);
        self.dirty.full = true;
    }

    pub fn mark_full(&mut self) {
        self.pending_damage = SurfaceDamage::Full;
        self.dirty.full = true;
    }

    pub fn take_damage(&mut self) -> SurfaceDamage {
        let damage = self.pending_damage;
        self.pending_damage = SurfaceDamage::None;
        damage
    }

    pub fn peek_damage(&self) -> SurfaceDamage {
        self.pending_damage
    }

    /// Retained scroll offset for one node (dead state fixed: render-owned).
    pub fn scroll_offset(&self, index: u32) -> ScrollState {
        self.scroll_offsets.get(&index).copied().unwrap_or_default()
    }

    /// Stores the offset after `delta` when it changed and returns it; `None` means the clamped
    /// offset is unchanged, so nothing was stored or touched.
    fn advance_scroll(
        &mut self,
        index: u32,
        delta: ScrollDelta,
        max: (f32, f32),
    ) -> Option<ScrollState> {
        let cur = self.scroll_offset(index);
        let next = ScrollState {
            offset_x: cur.offset_x + delta.dx,
            offset_y: cur.offset_y + delta.dy,
        }
        .clamped(max.0, max.1);
        if next == cur {
            return None;
        }
        self.scroll_offsets.insert(index, next);
        self.touch_light();
        Some(next)
    }

    pub fn apply_scroll_delta(
        &mut self,
        index: u32,
        delta: ScrollDelta,
        max: (f32, f32),
    ) -> ScrollState {
        match self.advance_scroll(index, delta, max) {
            Some(next) => {
                self.mark_dirty(SurfaceDamage::Full);
                next
            }
            None => self.scroll_offset(index),
        }
    }

    /// Scroll of a container whose content clips to `viewport`: only that rect can change
    /// pixels, so the damage is the viewport, not the whole document. Port of the
    /// clip-bounded damage used by Qt Quick Flickable (`QQuickFlickable` clips its contentItem
    /// to the viewport) and smithay's damage tracker (damage = changed element rect, clipped).
    /// Same offset math as [`Self::apply_scroll_delta`].
    pub fn apply_scroll_delta_in_viewport(
        &mut self,
        index: u32,
        delta: ScrollDelta,
        max: (f32, f32),
        viewport: Rect,
    ) -> ScrollState {
        match self.advance_scroll(index, delta, max) {
            Some(next) => {
                self.mark_dirty(SurfaceDamage::Region(viewport));
                next
            }
            None => self.scroll_offset(index),
        }
    }

    pub fn set_scroll_offset(
        &mut self,
        index: u32,
        offset: ScrollState,
        max: (f32, f32),
    ) -> ScrollState {
        let next = offset.clamped(max.0, max.1);
        if self.scroll_offset(index) == next {
            // A thumb drag re-reports the clamped offset every motion event; an unchanged offset
            // must not invalidate the frame.
            return next;
        }
        self.scroll_offsets.insert(index, next);
        self.touch_light();
        self.mark_dirty(SurfaceDamage::Full);
        next
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InteractionState {
    pub hover: Option<u32>,
    pub active: Option<u32>,
    /// Keyboard focus owner; applies `focus_style` when set.
    pub focus: Option<u32>,
}

impl InteractionState {
    #[must_use]
    pub fn style_for<'a>(&self, index: u32, node: &'a CompiledNode) -> &'a Style {
        node.active_style
            .as_deref()
            .filter(|_| self.active == Some(index))
            .or_else(|| {
                node.focus_style
                    .as_deref()
                    .filter(|_| self.focus == Some(index))
            })
            .or_else(|| {
                node.hover_style
                    .as_deref()
                    .filter(|_| self.hover == Some(index))
            })
            .unwrap_or(&node.style)
    }
}

/// Which interaction restyle a `*_moves_layout` query inspects.
#[derive(Clone, Copy)]
enum RestyleSlot {
    Hover,
    Focus,
    Active,
}

impl RuntimeDocument {
    /// Whether moving the `slot` interaction from `previous` to `next` changes the box or text
    /// measure of either node. Restyles resolve inside layout, so such a move must relayout; a
    /// colour, opacity, shadow or cursor restyle returns false and keeps the retained layout.
    ///
    /// A cached interaction index can outlive the document it named (a surface swaps its
    /// document while the index survives until the next pointer event): an out-of-range index
    /// names no node, so no restyle applies to it and it cannot move the layout.
    fn restyle_moves_layout(
        &self,
        previous: Option<u32>,
        next: Option<u32>,
        slot: RestyleSlot,
    ) -> bool {
        [previous, next].into_iter().flatten().any(|index| {
            self.document
                .nodes
                .get(index as usize)
                .and_then(|node| {
                    let restyle = match slot {
                        RestyleSlot::Hover => node.hover_style.as_deref(),
                        RestyleSlot::Focus => node.focus_style.as_deref(),
                        RestyleSlot::Active => node.active_style.as_deref(),
                    };
                    restyle.map(|restyle| node.style.layout_differs(restyle))
                })
                .unwrap_or(false)
        })
    }

    /// Whether moving the hover from `previous` to `next` changes the box or text measure of
    /// either node. Hover restyles resolve inside layout, so such a move must relayout. A colour,
    /// opacity, shadow or cursor hover returns false and keeps the retained layout.
    #[must_use]
    pub fn hover_moves_layout(&self, previous: Option<u32>, next: Option<u32>) -> bool {
        self.restyle_moves_layout(previous, next, RestyleSlot::Hover)
    }

    /// Whether moving keyboard focus from `previous` to `next` changes the box or text measure
    /// of either node. `:focus-visible` restyles resolve inside layout, so such a move must
    /// relayout. A colour, opacity, shadow or cursor focus returns false and keeps the retained
    /// layout.
    #[must_use]
    pub fn focus_moves_layout(&self, previous: Option<u32>, next: Option<u32>) -> bool {
        self.restyle_moves_layout(previous, next, RestyleSlot::Focus)
    }

    /// Whether pressing or releasing from `previous` to `next` changes the box or text measure
    /// of either node. `:active` restyles resolve inside layout, so such a move must relayout.
    /// A colour, opacity, shadow or cursor active returns false and keeps the retained layout.
    #[must_use]
    pub fn active_moves_layout(&self, previous: Option<u32>, next: Option<u32>) -> bool {
        self.restyle_moves_layout(previous, next, RestyleSlot::Active)
    }
}

#[cfg(test)]
mod scroll_clamp_tests {
    use super::ScrollState;

    #[test]
    fn nan_offsets_and_limits_count_as_zero_and_infinity_stays_finite() {
        let nan = ScrollState {
            offset_x: f32::NAN,
            offset_y: f32::NAN,
        };
        assert_eq!(nan.clamped(10.0, 10.0), ScrollState::default());
        let inf = ScrollState {
            offset_x: f32::INFINITY,
            offset_y: f32::NEG_INFINITY,
        };
        let clamped = inf.clamped(f32::INFINITY, f32::NAN);
        assert_eq!(clamped.offset_x, f32::MAX);
        assert_eq!(clamped.offset_y, 0.0);
        let finite = ScrollState {
            offset_x: 5.0,
            offset_y: 5.0,
        };
        assert_eq!(
            finite.clamped(3.0, f32::NAN),
            ScrollState {
                offset_x: 3.0,
                offset_y: 0.0,
            }
        );
    }
}
