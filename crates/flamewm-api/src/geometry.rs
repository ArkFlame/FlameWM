use core::cmp::{max, min};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

impl Point {
    #[must_use]
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Size {
    pub width: i32,
    pub height: i32,
}

impl Size {
    #[must_use]
    pub const fn new(width: i32, height: i32) -> Self {
        Self { width, height }
    }

    #[must_use]
    pub const fn is_valid(self) -> bool {
        self.width > 0 && self.height > 0
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    #[must_use]
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    #[must_use]
    pub const fn from_parts(origin: Point, size: Size) -> Self {
        Self::new(origin.x, origin.y, size.width, size.height)
    }

    #[must_use]
    pub const fn is_valid(self) -> bool {
        self.width > 0 && self.height > 0
    }

    #[must_use]
    pub const fn right(self) -> i32 {
        self.x.saturating_add(self.width)
    }

    #[must_use]
    pub const fn bottom(self) -> i32 {
        self.y.saturating_add(self.height)
    }

    #[must_use]
    pub const fn origin(self) -> Point {
        Point::new(self.x, self.y)
    }

    #[must_use]
    pub const fn size(self) -> Size {
        Size::new(self.width, self.height)
    }

    #[must_use]
    pub const fn contains(self, point: Point) -> bool {
        point.x >= self.x && point.x < self.right() && point.y >= self.y && point.y < self.bottom()
    }

    #[must_use]
    pub const fn intersects(self, other: Self) -> bool {
        self.x < other.right()
            && other.x < self.right()
            && self.y < other.bottom()
            && other.y < self.bottom()
    }

    #[must_use]
    pub fn intersection(self, other: Self) -> Option<Self> {
        let x = max(self.x, other.x);
        let y = max(self.y, other.y);
        let right = min(self.right(), other.right());
        let bottom = min(self.bottom(), other.bottom());
        let width = right.saturating_sub(x);
        let height = bottom.saturating_sub(y);
        (width > 0 && height > 0).then(|| Self::new(x, y, width, height))
    }

    #[must_use]
    pub fn union(self, other: Self) -> Self {
        if !self.is_valid() {
            return other;
        }
        if !other.is_valid() {
            return self;
        }
        let x = min(self.x, other.x);
        let y = min(self.y, other.y);
        let right = max(self.right(), other.right());
        let bottom = max(self.bottom(), other.bottom());
        Self::new(x, y, right.saturating_sub(x), bottom.saturating_sub(y))
    }

    /// Keep the rectangle inside `bounds`, shrinking only when it cannot fit.
    #[must_use]
    pub fn clamp_inside(self, bounds: Self) -> Self {
        if !bounds.is_valid() {
            return Self::default();
        }
        let width = self.width.max(0).min(bounds.width);
        let height = self.height.max(0).min(bounds.height);
        // max().min() instead of clamp(): clamp panics when min > max, which
        // can happen when bounds.right() saturates near i32::MAX.
        let max_x = bounds.right().saturating_sub(width);
        let max_y = bounds.bottom().saturating_sub(height);
        Self::new(
            self.x.max(bounds.x).min(max_x),
            self.y.max(bounds.y).min(max_y),
            width,
            height,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_inside_handles_negative_monitor_origin() {
        let bounds = Rect::new(-1920, 0, 1920, 1080);
        let rect = Rect::new(-2200, 900, 900, 400);
        assert_eq!(rect.clamp_inside(bounds), Rect::new(-1920, 680, 900, 400));
    }

    #[test]
    fn right_and_bottom_saturate_at_extremes() {
        let rect = Rect::new(i32::MAX - 5, i32::MAX - 5, 100, 100);
        assert_eq!(rect.right(), i32::MAX);
        assert_eq!(rect.bottom(), i32::MAX);
        assert!(rect.contains(Point::new(i32::MAX - 1, i32::MAX - 1)));
    }

    #[test]
    fn clamp_inside_does_not_panic_when_bounds_saturate() {
        let bounds = Rect::new(i32::MAX - 10, i32::MAX - 10, 100, 100);
        let rect = Rect::new(0, 0, 50, 50);
        let clamped = rect.clamp_inside(bounds);
        // bounds.right() saturates to i32::MAX, so the rect is pinned to MAX - width.
        assert_eq!(clamped, Rect::new(i32::MAX - 50, i32::MAX - 50, 50, 50));
    }

    #[test]
    fn clamp_inside_shrinks_oversized_and_negative_rects() {
        let bounds = Rect::new(0, 0, 100, 100);
        assert_eq!(
            Rect::new(-50, -50, 300, 40).clamp_inside(bounds),
            Rect::new(0, 0, 100, 40)
        );
        assert_eq!(
            Rect::new(10, 10, -5, 20).clamp_inside(bounds),
            Rect::new(10, 10, 0, 20)
        );
    }
}
