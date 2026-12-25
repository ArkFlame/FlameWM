//! Pixel spaces and the one scale rule shared by the Wayland compositor and `XWayland`.
//!
//! Three spaces exist. [`Logical`] is layout space, shared by every output. [`Device`] is the
//! physical pixel grid of one output. [`X11`] is `XWayland`'s native pixel grid: one global grid at
//! the `XWayland` client scale. A value carries its space in its type, so a logical coordinate
//! cannot reach an X11 request without a [`Scale`] conversion.
//!
//! The rounding rule is stated once. A converted value is rounded to the nearest pixel, halves
//! away from zero (`f64::round`, `KWin`'s `std::round`). Rects snap corner by corner
//! (`round(v * s)`, `KWin` `core/pixelgrid.h`), so neighbouring rects still meet and a width is
//! never rounded on its own. Conversions back from device or X11 divide by the scale and round
//! once. `KWin` references: `core/pixelgrid.h`, `utils/xcbutils.cpp` (`toXNative`, `fromXNative`),
//! `core/renderviewport.cpp`.
//!
//! Scale is a finite positive `f64`. Output scales in `FlameWM` come in 5% steps (100..=200), so an
//! exact round trip holds: for `s >= 1` the error of `round(v * s)` is at most half a pixel, which
//! `round(x / s)` removes again. [`Scale::UNIT`] is the identity.

use std::marker::PhantomData;

/// Layout pixels, shared by every output.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Logical;

/// Physical pixels of one output.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Device;

/// `XWayland` native pixels: the global X root, `logical * client scale`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct X11;

/// A length in space `S`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Px<S> {
    pub value: i32,
    space: PhantomData<S>,
}

impl<S> Px<S> {
    #[must_use]
    pub const fn new(value: i32) -> Self {
        Self {
            value,
            space: PhantomData,
        }
    }
}

/// A rectangle in space `S`: origin and extent in pixels of that space.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct PxRect<S> {
    pub x: Px<S>,
    pub y: Px<S>,
    pub w: Px<S>,
    pub h: Px<S>,
}

impl<S> PxRect<S> {
    #[must_use]
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self {
            x: Px::new(x),
            y: Px::new(y),
            w: Px::new(w),
            h: Px::new(h),
        }
    }
}

/// A positive scale factor. `1.0` is unscaled.
#[derive(Clone, Copy, Debug, PartialEq, PartialOrd)]
pub struct Scale(f64);

impl Scale {
    pub const UNIT: Self = Self(1.0);

    /// `None` for a factor that is not finite or not above zero.
    #[must_use]
    pub fn new(factor: f64) -> Option<Self> {
        (factor.is_finite() && factor > 0.0).then_some(Self(factor))
    }

    /// The factor for a settings percent (`125` is `1.25`). `None` for zero.
    #[must_use]
    pub fn from_percent(percent: u16) -> Option<Self> {
        Self::new(f64::from(percent) / 100.0)
    }

    /// [`Scale::new`], falling back to [`Scale::UNIT`] for an invalid factor. This is the fallback
    /// the output layout already applies to a non-finite scale.
    #[must_use]
    pub fn new_or_unit(factor: f64) -> Self {
        Self::new(factor).unwrap_or(Self::UNIT)
    }

    #[must_use]
    pub const fn get(self) -> f64 {
        self.0
    }

    /// The `XWayland` client scale for a set of output scales: the largest one, as `KWin` sets it
    /// (`Workspace::updateXwaylandScale`, `workspace.cpp:702-715`). Unscaled with no outputs.
    pub fn largest<I: IntoIterator<Item = Scale>>(scales: I) -> Self {
        let mut scales = scales.into_iter();
        let Some(first) = scales.next() else {
            return Self::UNIT;
        };
        scales.fold(
            first,
            |best, scale| if scale.0 > best.0 { scale } else { best },
        )
    }

    /// Logical pixels to the device grid of the output this scale belongs to.
    #[must_use]
    pub fn to_device(self, px: Px<Logical>) -> Px<Device> {
        Px::new(round_px(f64::from(px.value) * self.0))
    }

    /// Device pixels of one output back to logical pixels.
    #[must_use]
    pub fn from_device(self, px: Px<Device>) -> Px<Logical> {
        Px::new(round_px(f64::from(px.value) / self.0))
    }

    /// Logical pixels to `XWayland`'s native grid, at this client scale.
    #[must_use]
    pub fn to_x11(self, px: Px<Logical>) -> Px<X11> {
        Px::new(round_px(f64::from(px.value) * self.0))
    }

    /// `XWayland` native pixels back to logical pixels.
    #[must_use]
    pub fn from_x11(self, px: Px<X11>) -> Px<Logical> {
        Px::new(round_px(f64::from(px.value) / self.0))
    }

    #[must_use]
    pub fn rect_to_device(self, rect: PxRect<Logical>) -> PxRect<Device> {
        self.snap_rect(rect, true)
    }

    #[must_use]
    pub fn rect_from_device(self, rect: PxRect<Device>) -> PxRect<Logical> {
        self.snap_rect(rect, false)
    }

    #[must_use]
    pub fn rect_to_x11(self, rect: PxRect<Logical>) -> PxRect<X11> {
        self.snap_rect(rect, true)
    }

    #[must_use]
    pub fn rect_from_x11(self, rect: PxRect<X11>) -> PxRect<Logical> {
        self.snap_rect(rect, false)
    }

    /// Corner-snapped conversion of a rect: each edge is rounded once, width and height follow.
    fn snap_rect<A, B>(self, rect: PxRect<A>, multiply: bool) -> PxRect<B> {
        let (x, w) = self.snap_span(rect.x.value, rect.w.value, multiply);
        let (y, h) = self.snap_span(rect.y.value, rect.h.value, multiply);
        PxRect::new(x, y, w, h)
    }

    /// One axis: both edges are scaled and rounded, and the length is their difference. The far
    /// edge is summed in f64, so `start + len` cannot overflow `i32` first.
    fn snap_span(self, start: i32, len: i32, multiply: bool) -> (i32, i32) {
        let project = |value: f64| {
            if multiply {
                value * self.0
            } else {
                value / self.0
            }
        };
        let near = round_px(project(f64::from(start)));
        let far = round_px(project(f64::from(start) + f64::from(len)));
        (near, far.saturating_sub(near))
    }
}

/// The one rounding rule of this crate: nearest integer, halves away from zero.
fn round_px(value: f64) -> i32 {
    value.round() as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCALES: [f64; 4] = [1.0, 1.25, 1.5, 1.75];

    fn scale(factor: f64) -> Scale {
        Scale::new(factor).expect("test factor is valid")
    }

    fn logical(value: i32) -> Px<Logical> {
        Px::new(value)
    }

    #[test]
    fn unit_scale_is_the_identity_for_points_and_rects() {
        let unit = Scale::UNIT;
        assert_eq!(unit.to_x11(logical(-37)), Px::new(-37));
        assert_eq!(unit.from_x11(Px::new(1234)), Px::new(1234));
        let rect = PxRect::<Logical>::new(12, 34, 56, 78);
        let native: PxRect<X11> = unit.rect_to_x11(rect);
        assert_eq!(native, PxRect::new(12, 34, 56, 78));
        assert_eq!(unit.rect_from_x11(native), rect);
    }

    #[test]
    fn halves_round_away_from_zero_at_each_factor() {
        // 2 x 1.25 = 2.5 -> 3; 1 x 1.5 = 1.5 -> 2; 2 x 1.75 = 3.5 -> 4; -2 x 1.25 = -2.5 -> -3.
        assert_eq!(scale(1.25).to_x11(logical(2)), Px::new(3));
        assert_eq!(scale(1.5).to_x11(logical(1)), Px::new(2));
        assert_eq!(scale(1.75).to_x11(logical(2)), Px::new(4));
        assert_eq!(scale(1.25).to_x11(logical(-2)), Px::new(-3));
        assert_eq!(scale(1.25).from_x11(Px::new(3)), Px::new(2));
    }

    #[test]
    fn logical_survives_an_x11_round_trip_at_every_factor() {
        for factor in SCALES {
            let s = scale(factor);
            for value in -200..=200 {
                assert_eq!(s.from_x11(s.to_x11(logical(value))), logical(value));
                assert_eq!(s.from_device(s.to_device(logical(value))), logical(value));
            }
        }
    }

    #[test]
    fn rect_corners_snap_so_neighbours_meet_at_every_factor() {
        for factor in SCALES {
            let s = scale(factor);
            let left = s.rect_to_device(PxRect::new(0, 0, 3, 3));
            let right = s.rect_to_device(PxRect::new(3, 0, 3, 3));
            assert_eq!(
                left.x.value + left.w.value,
                right.x.value,
                "factor {factor}"
            );
            let back = s.rect_from_device(right);
            assert_eq!(back, PxRect::new(3, 0, 3, 3), "factor {factor}");
        }
    }

    #[test]
    fn width_comes_from_snapped_corners_not_from_rounding_the_width() {
        // At 1.5 the corners of (1, 0, 1, 1) land on 2 and 3, so the device width is 1, while
        // rounding the width alone would give 2.
        let device = scale(1.5).rect_to_device(PxRect::new(1, 0, 1, 1));
        assert_eq!((device.x.value, device.w.value), (2, 1));
    }

    #[test]
    fn taskbar_row_converts_the_way_the_x11_boundary_expects() {
        // 1920x1080 output at 125%: native y 1025 with 55 px tall is logical y 820, 44 px tall.
        let native = PxRect::<X11>::new(0, 1025, 1920, 55);
        assert_eq!(
            scale(1.25).rect_from_x11(native),
            PxRect::new(0, 820, 1536, 44)
        );
        // The maximize target of a 1536x820 work area at 125% is 1920x1025 native.
        let work = PxRect::<Logical>::new(0, 0, 1536, 820);
        assert_eq!(scale(1.25).rect_to_x11(work), PxRect::new(0, 0, 1920, 1025));
    }

    #[test]
    fn largest_output_scale_is_the_x11_scale_in_either_order() {
        assert_eq!(Scale::largest([scale(1.0), scale(1.25)]), scale(1.25));
        assert_eq!(Scale::largest([scale(1.25), scale(1.0)]), scale(1.25));
        assert_eq!(
            Scale::largest([scale(1.0), scale(1.5), scale(1.25)]),
            scale(1.5)
        );
        assert_eq!(Scale::largest(std::iter::empty()), Scale::UNIT);
    }

    #[test]
    fn mixed_output_scales_share_one_x11_grid() {
        // Primary 1920x1080 at 100%, secondary 1280x1024 at 175%, to its right in logical space.
        let x_scale = Scale::largest([scale(1.0), scale(1.75)]);
        assert_eq!(x_scale, scale(1.75));

        let primary = PxRect::<Logical>::new(0, 0, 1920, 1080);
        let native = x_scale.rect_to_x11(primary);
        assert_eq!(native, PxRect::new(0, 0, 3360, 1890));
        assert_eq!(x_scale.rect_from_x11(native), primary);

        let secondary = PxRect::<Logical>::new(1920, 0, 1280, 1024);
        let native = x_scale.rect_to_x11(secondary);
        assert_eq!(native, PxRect::new(3360, 0, 2240, 1792));
        assert_eq!(x_scale.rect_from_x11(native), secondary);

        // The 100% output keeps its own device grid: its logical width is its device width.
        assert_eq!(Scale::UNIT.to_device(logical(1920)), Px::new(1920));
        // A 125% primary beside a 100% output: the 100% output's logical width is 1920 at X 2400.
        let x_scale = Scale::largest([scale(1.0), scale(1.25)]);
        assert_eq!(x_scale.to_x11(logical(1920)), Px::new(2400));
        assert_eq!(x_scale.from_x11(Px::new(2400)), logical(1920));
    }

    #[test]
    fn percent_and_invalid_factors() {
        assert_eq!(Scale::from_percent(125), Some(scale(1.25)));
        assert_eq!(Scale::from_percent(100), Some(Scale::UNIT));
        assert_eq!(Scale::from_percent(0), None);
        assert_eq!(Scale::new(0.0), None);
        assert_eq!(Scale::new(-1.0), None);
        assert_eq!(Scale::new(f64::NAN), None);
        assert_eq!(Scale::new(f64::INFINITY), None);
        assert_eq!(Scale::new_or_unit(f64::NAN), Scale::UNIT);
    }
}
