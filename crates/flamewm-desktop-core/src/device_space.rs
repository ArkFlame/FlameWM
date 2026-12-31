//! Logical <-> device pixel conversions for the `XWayland` desktop.
//!
//! The desktop document lays out in device pixels. Monitor geometry from the display service is in
//! logical units, while pointer actions from the desktop surface are device pixels and menu
//! windows are placed in logical units (`move_resize`). The factor is the root
//! `_FLAMEWM_DEVICE_SCALE` read at the moment of use: the compositor sets it to the common scale
//! when all monitors agree and to 1.0 when they differ. Nothing here caches it.

use flamewm_api::{Point, Rect};

/// Scale factors that cannot convert (zero, negative, NaN, infinite) fall back to 1.0.
#[must_use]
fn sane(device: f64) -> f64 {
    if device.is_finite() && device > 0.0 {
        device
    } else {
        1.0
    }
}

/// A logical length in device pixels.
#[must_use]
pub fn px_length(logical: i32, device: f64) -> i32 {
    (f64::from(logical) * sane(device)).round() as i32
}

/// A device-pixel length in logical units.
#[must_use]
pub fn logical_length(px: i32, device: f64) -> i32 {
    (f64::from(px) / sane(device)).round() as i32
}

/// A logical rectangle in device pixels. Each edge is converted, so adjacent rectangles stay
/// adjacent after the conversion.
#[must_use]
pub fn px_rect(logical: Rect, device: f64) -> Rect {
    let x = px_length(logical.x, device);
    let y = px_length(logical.y, device);
    Rect::new(
        x,
        y,
        px_length(logical.right(), device) - x,
        px_length(logical.bottom(), device) - y,
    )
}

/// A device-pixel rectangle in logical units.
#[must_use]
pub fn logical_rect(px: Rect, device: f64) -> Rect {
    let x = logical_length(px.x, device);
    let y = logical_length(px.y, device);
    Rect::new(
        x,
        y,
        logical_length(px.right(), device) - x,
        logical_length(px.bottom(), device) - y,
    )
}

/// Whether the live device scale differs from the one the output layout was resolved at. Exact
/// bit comparison: the compositor republishes the same thousandths value when nothing changed.
#[must_use]
pub fn device_scale_changed(laid_out: f64, live: f64) -> bool {
    laid_out.to_bits() != live.to_bits()
}

/// A device-pixel point in logical units.
#[must_use]
pub fn logical_point(px: Point, device: f64) -> Point {
    Point::new(logical_length(px.x, device), logical_length(px.y, device))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scale_one_is_identity() {
        let rect = Rect::new(-40, 12, 300, 200);
        assert_eq!(px_rect(rect, 1.0), rect);
        assert_eq!(logical_rect(rect, 1.0), rect);
        assert_eq!(logical_point(Point::new(517, -3), 1.0), Point::new(517, -3));
        assert_eq!(px_length(7, 1.0), 7);
    }

    #[test]
    fn scale_125_maps_logical_to_device_and_back() {
        assert_eq!(px_length(1536, 1.25), 1920);
        assert_eq!(logical_length(1920, 1.25), 1536);
        assert_eq!(
            px_rect(Rect::new(0, 0, 1536, 864), 1.25),
            Rect::new(0, 0, 1920, 1080)
        );
        assert_eq!(
            logical_point(Point::new(1000, 500), 1.25),
            Point::new(800, 400)
        );
    }

    #[test]
    fn scale_150_round_trips_whole_logical_values() {
        let rect = Rect::new(200, 100, 640, 360);
        let px = px_rect(rect, 1.5);
        assert_eq!(px, Rect::new(300, 150, 960, 540));
        assert_eq!(logical_rect(px, 1.5), rect);
    }

    #[test]
    fn second_monitor_with_nonzero_origin_at_uniform_125() {
        // Both monitors at 125%: logical 1536x864 each, second one starts at logical x 1536.
        let primary = Rect::new(0, 0, 1536, 864);
        let second = Rect::new(1536, 0, 1536, 864);
        let primary_px = px_rect(primary, 1.25);
        let second_px = px_rect(second, 1.25);
        assert_eq!(primary_px, Rect::new(0, 0, 1920, 1080));
        // The second monitor starts exactly where the primary's device width ends.
        assert_eq!(second_px, Rect::new(1920, 0, 1920, 1080));
        assert_eq!(logical_rect(second_px, 1.25), second);
        assert_eq!(
            logical_point(Point::new(2400, 540), 1.25),
            Point::new(1920, 432)
        );
    }

    #[test]
    fn mixed_monitors_with_nonzero_origin_use_unit_device_scale() {
        // Primary at 125% (logical 1536x864), second at 100% (1920x1080 logical) at origin 1536.
        // The compositor publishes 1.0 here, so logical geometry is already the root pixel space.
        let primary = Rect::new(0, 0, 1536, 864);
        let second = Rect::new(1536, 0, 1920, 1080);
        assert_eq!(px_rect(second, 1.0), second);
        assert_eq!(px_rect(primary, 1.0).right(), second.x);
        assert_eq!(
            logical_point(Point::new(1700, 900), 1.0),
            Point::new(1700, 900)
        );
    }

    #[test]
    fn device_scale_change_detector_fires_only_on_a_real_change() {
        assert!(!device_scale_changed(1.25, 1.25));
        assert!(device_scale_changed(1.0, 1.25));
        assert!(device_scale_changed(1.25, 1.0));
        assert!(!device_scale_changed(1.0, 1.0));
    }

    #[test]
    fn unusable_scale_falls_back_to_identity() {
        for device in [0.0, -1.25, f64::NAN, f64::INFINITY] {
            assert_eq!(px_length(100, device), 100);
            assert_eq!(logical_length(100, device), 100);
        }
    }
}
