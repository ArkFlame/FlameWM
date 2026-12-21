//! Titlebar window-control painting for the Wayland chrome.
//!
//! Colours come from the shared skin style (`flamewm_skin::recipes::window_control`), the same
//! owner the X11 frame uses. This module only maps a button to its style and rasterises the
//! hover disk and glyph into the titlebar bitmap.

use flamewm_skin::recipes::decoration::ButtonShape;
use flamewm_skin::recipes::window_chrome::{WINDOW_CHROME, WindowControlRole};
use flamewm_skin::recipes::window_control::{
    ControlKind, ControlState, control_colors, glyph_origin, hover_disk_coverage, rest_plate,
};

use crate::model::Button;
use crate::render::{packaged_root, put, titlebar_ink};

/// Pointer feedback for the titlebar controls: the button under the pointer, and the one held down.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Feedback {
    pub hover: Option<Button>,
    pub pressed: Option<Button>,
}

#[must_use]
pub(crate) const fn control_kind(button: Button) -> ControlKind {
    match button {
        Button::Minimize => ControlKind::Minimize,
        Button::Maximize => ControlKind::Maximize,
        Button::Close => ControlKind::Close,
    }
}

/// Glyph edge of a titlebar control, shared with the X11 frame (`control_glyph_edge` metric).
pub(crate) fn glyph_edge() -> u32 {
    u32::from(WINDOW_CHROME.metrics.control_glyph_edge).clamp(4, 128)
}

/// Paint one control over the titlebar pixels: its plate, then the glyph in the state's colour.
///
/// `cell = (x0, x1)` is the control's full, unclipped horizontal span. The glyph box and its hover
/// disk are both `edge` squares at `glyph_origin` inside that span and the bar height, so the
/// disk centre is the glyph centre by construction. Circle styles rest bare and draw the disk
/// only at hover/press. Square plates are rounded tiles inset in the cell, resting at a low alpha
/// and filled at hover/press.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_control(
    pixels: &mut [u8],
    width: usize,
    height: usize,
    cell: (i32, i32),
    edge: u32,
    role: WindowControlRole,
    button: Button,
    feedback: Feedback,
    shape: ButtonShape,
) {
    let state = ControlState::from_pointer(
        feedback.hover == Some(button),
        feedback.pressed == Some(button),
    );
    let ink = titlebar_ink();
    let colors = control_colors(control_kind(button), state, ink);
    let (rest_rgb, rest_alpha) = rest_plate(ink);
    let h = height as i32;
    let origin_x = glyph_origin(cell.0, cell.1 - cell.0, edge);
    let origin_y = glyph_origin(0, h, edge);
    if let (ButtonShape::Square, _) = (shape, state) {
        let fill = match state {
            ControlState::Rest => Some((rest_rgb.0, rest_alpha)),
            _ => colors.background.map(|fill| (fill.0, 255)),
        };
        if let Some((rgb, alpha)) = fill {
            let inset = (h / 8).max(1);
            let (x0, x1) = (cell.0 + inset, cell.1 - inset);
            let (y0, y1) = (inset, h - inset);
            let radius = ((y1 - y0) as f32 / 4.0)
                .max(1.0)
                .min((x1 - x0) as f32 / 2.0);
            paint_rounded_rect(
                pixels,
                width,
                height,
                (x0, y0, x1, y1),
                [radius; 4],
                rgb,
                alpha,
            );
        }
    } else {
        // Circle styles rest bare: no disk until the pointer hovers or presses the control.
        let disk = match (shape, state) {
            (ButtonShape::Circle, ControlState::Rest) => None,
            _ => colors.background.map(|fill| (fill.0, 255)),
        };
        if let Some((rgb, alpha)) = disk {
            paint_disk(
                pixels,
                width,
                height,
                (origin_x, origin_y),
                edge,
                rgb,
                alpha,
            );
        }
    }
    let e = edge as usize;
    if e == 0 {
        return;
    }
    if let Some(glyph) = glyph_pixels(role, edge, colors.glyph.0) {
        let glyph: &[u8] = &glyph;
        // Row-major chunks give the column and row directly; the old index walk divided and took
        // the remainder by the edge length for every painted pixel.
        for (row, line) in glyph.chunks(e * 4).enumerate() {
            for (col, rgba) in line.as_chunks::<4>().0.iter().enumerate() {
                let alpha = rgba[3];
                if alpha > 0 {
                    put(
                        pixels,
                        width,
                        height,
                        origin_x + col as i32,
                        origin_y + row as i32,
                        colors.glyph.0,
                        alpha,
                    );
                }
            }
        }
    }
}

/// Hover disk inscribed in the `edge` box at `origin`, from the shared antialiased coverage mask.
/// Straight `alpha` scales the mask; every painted pixel lies inside the box.
fn paint_disk(
    pixels: &mut [u8],
    width: usize,
    height: usize,
    origin: (i32, i32),
    edge: u32,
    rgb: u32,
    alpha: u8,
) {
    let e = edge as usize;
    if e == 0 {
        return;
    }
    // Row-major chunks give each pixel's column and row without a div/mod per painted pixel.
    for (row, line) in disk_coverage(edge).chunks(e).enumerate() {
        let y = origin.1 + row as i32;
        if y < 0 || y >= height as i32 {
            continue;
        }
        for (col, &coverage) in line.iter().enumerate() {
            if coverage == 0 {
                continue;
            }
            let a = ((u32::from(coverage) * u32::from(alpha) + 127) / 255) as u8;
            put(pixels, width, height, origin.0 + col as i32, y, rgb, a);
        }
    }
}

/// Antialiased hover-disk mask for `edge`, shared after the first computation: the mask depends
/// only on the edge length, and every repaint of a hovered control asks for the same one again.
fn disk_coverage(edge: u32) -> std::sync::Arc<[u8]> {
    use std::sync::{Arc, Mutex, OnceLock};
    type DiskCache = OnceLock<Mutex<Option<(u32, Arc<[u8]>)>>>;
    static CACHE: DiskCache = OnceLock::new();
    let Ok(mut cache) = CACHE.get_or_init(Default::default).lock() else {
        return Arc::from(hover_disk_coverage(edge));
    };
    if let Some((cached_edge, coverage)) = cache.as_ref()
        && *cached_edge == edge
    {
        return Arc::clone(coverage);
    }
    let coverage: Arc<[u8]> = Arc::from(hover_disk_coverage(edge));
    *cache = Some((edge, coverage.clone()));
    coverage
}

/// Anti-aliased rounded rectangle `(x0, y0, x1, y1)` with corner radii
/// `[top_left, top_right, bottom_right, bottom_left]`, straight `alpha` at full cover.
#[allow(clippy::too_many_arguments)]
fn paint_rounded_rect(
    pixels: &mut [u8],
    width: usize,
    height: usize,
    rect: (i32, i32, i32, i32),
    radii: [f32; 4],
    rgb: u32,
    alpha: u8,
) {
    let (x0, y0, x1, y1) = rect;
    let (hw, hh) = ((x1 - x0) as f32 / 2.0, (y1 - y0) as f32 / 2.0);
    let (cx, cy) = (x0 as f32 + hw, y0 as f32 + hh);
    for y in y0.max(0)..y1.min(height as i32) {
        // Everything that depends only on the row is computed once per row, not per pixel.
        let py = y as f32 + 0.5 - cy;
        let (r_left, r_right) = if py < 0.0 {
            (radii[0], radii[1])
        } else {
            (radii[3], radii[2])
        };
        let qy_base = py.abs() - hh;
        for x in x0.max(0)..x1.min(width as i32) {
            let px = x as f32 + 0.5 - cx;
            let r = if px < 0.0 { r_left } else { r_right };
            let qx = px.abs() - (hw - r);
            let qy = qy_base + r;
            let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
            let distance = outside + qx.max(qy).min(0.0) - r;
            let coverage = (0.5 - distance).clamp(0.0, 1.0);
            if coverage > 0.0 {
                let a = (coverage * f32::from(alpha)).round() as u8;
                put(pixels, width, height, x, y, rgb, a);
            }
        }
    }
}

/// Every glyph colour `paint_control` can ask for under `ink`: each control kind in each pointer
/// state. Deduplicated, so the set is at most three colours for the shipped recipes.
pub(crate) fn glyph_colors_for(ink: flamewm_skin::palette::Palette) -> Vec<u32> {
    let mut colors = Vec::with_capacity(9);
    for kind in [
        ControlKind::Minimize,
        ControlKind::Maximize,
        ControlKind::Close,
    ] {
        for state in [
            ControlState::Rest,
            ControlState::Hover,
            ControlState::Pressed,
        ] {
            let glyph = control_colors(kind, state, ink).glyph.0;
            if !colors.contains(&glyph) {
                colors.push(glyph);
            }
        }
    }
    colors
}

/// Rasterises every glyph the titlebar can paint at `edge` under the current ink, so the first hover,
/// press or theme switch never runs the SVG rasteriser on the frame path. Bounded: four roles times
/// the few colours from [`glyph_colors_for`], well under the cache limit. Call at startup and whenever
/// the titlebar ink changes; repeated calls find the entries cached and do no work.
pub(crate) fn prewarm_glyphs(edge: u32) {
    let ink = titlebar_ink();
    // One colour list for every role: it depends only on the ink, not on the role.
    let colors = glyph_colors_for(ink);
    for role in [
        WindowControlRole::Minimize,
        WindowControlRole::Maximize,
        WindowControlRole::Restore,
        WindowControlRole::Close,
    ] {
        for &rgb in &colors {
            let _ = glyph_pixels(role, edge, rgb);
        }
    }
}

/// `packaged_root` resolved once: it probes the executable's install root and asset directory,
/// and every glyph cache miss would otherwise repeat that filesystem probe.
fn packaged_root_cached() -> &'static std::path::Path {
    static ROOT: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    ROOT.get_or_init(packaged_root).as_path()
}

/// Breeze control glyph rasterised in `rgb` (cached per role, edge and colour).
fn glyph_pixels(role: WindowControlRole, edge: u32, rgb: u32) -> Option<std::sync::Arc<[u8]>> {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex, OnceLock};
    type Cache = Mutex<HashMap<(u8, u32, u32), Option<Arc<[u8]>>>>;
    static CACHE: OnceLock<Cache> = OnceLock::new();
    // Ink colours arrive from settings, so the key space is not fixed: evict before it grows without bound.
    const CACHE_LIMIT: usize = 128;
    let key = (role as u8, edge, rgb);
    let mut cache = CACHE.get_or_init(Default::default).lock().ok()?;
    // Only a miss can grow the cache: clearing on a hit at the limit would evict the very
    // entry being asked for and re-rasterise it on every frame.
    if !cache.contains_key(&key) && cache.len() >= CACHE_LIMIT {
        cache.clear();
    }
    cache
        .entry(key)
        .or_insert_with(|| {
            let rel = role.icon_role().source().path;
            let bytes = std::fs::read(packaged_root_cached().join(rel)).ok()?;
            let mut scheme = flamewm_image_core::SvgColorScheme::flame_default();
            scheme.text = [(rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8, 255];
            flamewm_image_core::svg::render_with_color_scheme(&bytes, edge, edge, &scheme)
                .ok()
                .map(|image| Arc::from(image.pixels))
        })
        .clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: usize = 80;
    const H: usize = 40;

    #[test]
    fn prewarm_fills_every_role_and_ink_colour_pair() {
        let edge = glyph_edge();
        prewarm_glyphs(edge);
        let ink = titlebar_ink();
        for role in [
            WindowControlRole::Minimize,
            WindowControlRole::Maximize,
            WindowControlRole::Restore,
            WindowControlRole::Close,
        ] {
            for rgb in glyph_colors_for(ink) {
                let pixels = glyph_pixels(role, edge, rgb);
                assert!(pixels.is_some(), "prewarm missed {role:?} rgb {rgb:#08x}");
            }
        }
        // A repeated call finds the entries cached and must complete without panicking.
        prewarm_glyphs(edge);
    }

    fn px(pixels: &[u8], x: usize, y: usize) -> [u8; 4] {
        let at = (y * W + x) * 4;
        [pixels[at], pixels[at + 1], pixels[at + 2], pixels[at + 3]]
    }

    #[test]
    fn glyph_colors_are_deduplicated_and_cover_the_close_glyph() {
        let ink = flamewm_skin::palette::ink_palette_on(flamewm_skin::palette::Rgb(0x0020_2020));
        let colors = glyph_colors_for(ink);
        assert!(
            colors.len() <= 3,
            "at most rest, hover/pressed and close glyph colours"
        );
        let mut unique = colors.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), colors.len(), "no colour listed twice");
        assert!(colors.contains(&ink.text.0), "rest glyph colour is the ink");
        assert!(
            colors.contains(&flamewm_skin::palette::TEXT.0),
            "close hover and pressed glyph colour is present"
        );
    }

    #[test]
    fn button_kind_folds_maximize_and_restore() {
        assert_eq!(control_kind(Button::Minimize), ControlKind::Minimize);
        assert_eq!(control_kind(Button::Maximize), ControlKind::Maximize);
        assert_eq!(control_kind(Button::Close), ControlKind::Close);
    }

    #[test]
    fn hovered_minimize_paints_white_disk_under_dark_glyph() {
        let mut pixels = vec![0u8; W * H * 4];
        paint_control(
            &mut pixels,
            W,
            H,
            (0, W as i32),
            16,
            WindowControlRole::Minimize,
            Button::Minimize,
            Feedback {
                hover: Some(Button::Minimize),
                pressed: None,
            },
            ButtonShape::Circle,
        );
        // Top-centre of the disk sits above the glyph strokes.
        let disk = px(&pixels, 40, 13);
        assert_eq!(disk[3], 255, "disk must be opaque at its interior");
        // Buffer bytes are BGRA: #f1f2f3 is stored as [b, g, r].
        assert_eq!(&disk[..3], &[0xf3, 0xf2, 0xf1], "min hover fill is white");
        // The 16px bar is thinner than a pixel of full coverage, so antialiasing keeps no pixel at
        // the exact glyph colour. Check the glyph darkens the white disk instead: the darkest
        // pixel in the glyph box must be far below the fill.
        let darkest = (0..16)
            .flat_map(|dy| (0..16).map(move |dx| (dx, dy)))
            .map(|(dx, dy)| px(&pixels, 40 - 8 + dx, 20 - 8 + dy)[2])
            .min()
            .unwrap_or(255);
        assert!(
            darkest < 0x60,
            "hovered minimize glyph must be dark (darkest red channel {darkest:#x})"
        );
    }

    fn paint_at(role: WindowControlRole, button: Button, feedback: Feedback) -> Vec<u8> {
        let mut pixels = vec![0u8; W * H * 4];
        paint_control(
            &mut pixels,
            W,
            H,
            (0, W as i32),
            16,
            role,
            button,
            feedback,
            ButtonShape::Circle,
        );
        pixels
    }

    #[test]
    fn pressed_minimize_uses_pressed_fill_not_hover_fill() {
        let pressed = paint_at(
            WindowControlRole::Minimize,
            Button::Minimize,
            Feedback {
                hover: Some(Button::Minimize),
                pressed: Some(Button::Minimize),
            },
        );
        // #c7c9cb stored as BGRA [0xcb, 0xc9, 0xc7]; distinct from the #f1f2f3 hover fill.
        assert_eq!(&px(&pressed, 40, 13)[..3], &[0xcb, 0xc9, 0xc7]);
    }

    #[test]
    fn pressed_close_is_darker_red_than_hover() {
        let pressed = paint_at(
            WindowControlRole::Close,
            Button::Close,
            Feedback {
                hover: Some(Button::Close),
                pressed: Some(Button::Close),
            },
        );
        // #c42b1c stored as BGRA [0x1c, 0x2b, 0xc4].
        assert_eq!(&px(&pressed, 40, 13)[..3], &[0x1c, 0x2b, 0xc4]);
    }

    #[test]
    fn press_on_other_button_does_not_change_this_control() {
        let rest = paint_at(
            WindowControlRole::Minimize,
            Button::Minimize,
            Feedback::default(),
        );
        let other = paint_at(
            WindowControlRole::Minimize,
            Button::Minimize,
            Feedback {
                hover: None,
                pressed: Some(Button::Close),
            },
        );
        assert_eq!(rest, other);
    }

    #[test]
    fn hovered_close_paints_red_disk() {
        let mut pixels = vec![0u8; W * H * 4];
        paint_control(
            &mut pixels,
            W,
            H,
            (0, W as i32),
            16,
            WindowControlRole::Close,
            Button::Close,
            Feedback {
                hover: Some(Button::Close),
                pressed: None,
            },
            ButtonShape::Circle,
        );
        let disk = px(&pixels, 40, 13);
        // #e81123 stored as BGRA [0x23, 0x11, 0xe8].
        assert_eq!(&disk[..3], &[0x23, 0x11, 0xe8], "close hover fill is red");
    }

    fn rest_at(shape: ButtonShape) -> Vec<u8> {
        let mut pixels = vec![0u8; W * H * 4];
        paint_control(
            &mut pixels,
            W,
            H,
            (20, 60),
            16,
            WindowControlRole::Minimize,
            Button::Minimize,
            Feedback::default(),
            shape,
        );
        pixels
    }

    #[test]
    fn default_shape_rests_without_a_plate() {
        let pixels = rest_at(ButtonShape::Default);
        // Corner of the control cell is outside the disk and outside the glyph.
        assert_eq!(px(&pixels, 40 - 8, 20 - 8), [0, 0, 0, 0]);
    }

    #[test]
    fn circle_rests_bare_with_no_hover_circle_painted() {
        // At rest the circle style paints exactly what the bare default style paints: the glyph
        // only. The old resting disk (alpha REST_PLATE_ALPHA) is gone.
        let circle = rest_at(ButtonShape::Circle);
        assert_eq!(circle, rest_at(ButtonShape::Default));
        // Pixel inside the would-be disk, above the minimize bar, is untouched.
        assert_eq!(px(&circle, 40, 13), [0, 0, 0, 0]);
        // Corner of the glyph box lies outside any disk.
        assert_eq!(px(&circle, 40 - 8, 20 - 8), [0, 0, 0, 0]);
    }

    /// Paints only the hover disk (no glyph) for an `edge` box centred in a `(x0, x1)` cell over
    /// a `h`-tall bar, returning the buffer.
    fn disk_only(cell: (i32, i32), h: usize, edge: u32) -> Vec<u8> {
        let mut pixels = vec![0u8; W * h * 4];
        let origin = (
            glyph_origin(cell.0, cell.1 - cell.0, edge),
            glyph_origin(0, h as i32, edge),
        );
        paint_disk(&mut pixels, W, h, origin, edge, 0x00ff_ffff, 255);
        pixels
    }

    #[test]
    fn hover_disk_centre_equals_glyph_box_centre_for_odd_and_even_edges() {
        const H: usize = 31;
        for edge in [13u32, 14, 15, 16] {
            let cell = (10, 48);
            let pixels = disk_only(cell, H, edge);
            // Alpha-weighted centroid of the painted disk, in absolute pixel-corner coordinates.
            let (mut sum, mut sx, mut sy) = (0.0f64, 0.0f64, 0.0f64);
            for y in 0..H {
                for x in 0..W {
                    let a = f64::from(px(&pixels, x, y)[3]);
                    sum += a;
                    sx += a * (x as f64 + 0.5);
                    sy += a * (y as f64 + 0.5);
                }
            }
            let origin_x = glyph_origin(cell.0, cell.1 - cell.0, edge);
            let origin_y = glyph_origin(0, H as i32, edge);
            let icon_cx = f64::from(origin_x) + f64::from(edge) / 2.0;
            let icon_cy = f64::from(origin_y) + f64::from(edge) / 2.0;
            assert!(
                (sx / sum - icon_cx).abs() < 1e-6,
                "edge {edge}: disk centre x {} != icon centre x {icon_cx}",
                sx / sum
            );
            assert!(
                (sy / sum - icon_cy).abs() < 1e-6,
                "edge {edge}: disk centre y {} != icon centre y {icon_cy}",
                sy / sum
            );
        }
    }

    #[test]
    fn hover_disk_is_fully_inside_its_button_rect() {
        const H: usize = 31;
        for edge in [13u32, 16] {
            let cell = (10, 48);
            let pixels = disk_only(cell, H, edge);
            let (ox, oy) = (
                glyph_origin(cell.0, cell.1 - cell.0, edge),
                glyph_origin(0, H as i32, edge),
            );
            let mut lit = 0;
            for y in 0..H {
                for x in 0..W {
                    if px(&pixels, x, y)[3] == 0 {
                        continue;
                    }
                    lit += 1;
                    let (xi, yi) = (x as i32, y as i32);
                    assert!(
                        xi >= cell.0 && xi < cell.1 && xi >= ox && xi < ox + edge as i32,
                        "edge {edge}: disk pixel x={x} clipped outside its box"
                    );
                    assert!(
                        yi >= oy && yi < oy + edge as i32,
                        "edge {edge}: disk pixel y={y} clipped outside its box"
                    );
                }
            }
            assert!(lit > 0);
        }
    }

    #[test]
    fn hover_disk_rim_is_antialiased_not_hard_edged() {
        const H: usize = 31;
        let edge = 16u32;
        let cell = (10, 48);
        let pixels = disk_only(cell, H, edge);
        let ox = glyph_origin(cell.0, cell.1 - cell.0, edge);
        let oy = glyph_origin(0, H as i32, edge);
        // The rim carries intermediate alpha somewhere, and the centre is fully opaque.
        let partial = (oy..oy + edge as i32)
            .flat_map(|y| (ox..ox + edge as i32).map(move |x| (x as usize, y as usize)))
            .map(|(x, y)| px(&pixels, x, y)[3])
            .filter(|&a| a > 0 && a < 255)
            .count();
        assert!(partial > 0, "disk rim has no intermediate alpha");
        assert_eq!(
            px(&pixels, (ox + 8) as usize, (oy + 8) as usize)[3],
            255,
            "interior opaque"
        );
    }

    #[test]
    fn square_rests_on_an_inset_rounded_tile() {
        let pixels = rest_at(ButtonShape::Square);
        // Tile spans the cell minus the inset, so the cell edge stays clear.
        assert_eq!(px(&pixels, 20, 20)[3], 0, "cell edge outside the tile");
        assert_eq!(
            px(&pixels, 40, 20)[3],
            flamewm_skin::recipes::window_control::REST_PLATE_ALPHA
        );
        assert_eq!(px(&pixels, 26, 6)[3], 0, "rounded tile corner is cut");
    }
}
