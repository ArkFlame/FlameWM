//! Validated `_NET_WM_ICON` parsing, scaling and squircle masking for window chrome.

/// Validated `_NET_WM_ICON` image (EWMH ARGB32 cardinals, non-premultiplied).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IconImage {
    pub width: u32,
    pub height: u32,
    pub argb: Vec<u32>,
}

/// Largest icon edge the chrome slot accepts; larger candidates are ignored.
pub(crate) const MAX_ICON_EDGE: u32 = 512;

/// Cardinal budget requested from `_NET_WM_ICON`. A typical multi-size property
/// (16..256 px square icons) is under 90k cardinals; this leaves ample headroom
/// while bounding a hostile 4096x4096 payload to a fraction of its 16M cardinals.
pub(crate) const MAX_ICON_CARDINALS: u32 = 400_000;

/// Parse concatenated EWMH `_NET_WM_ICON` cardinals; select largest valid image.
/// Skips zero or oversized candidates, advances over every candidate by its
/// pixel count, and rejects trailing partial headers. A final candidate cut
/// short by the property request cap is ignored rather than treated as malformed.
pub fn parse_net_wm_icon(cardinals: &[u32]) -> Option<IconImage> {
    let mut cursor = 0_usize;
    let mut best: Option<IconImage> = None;
    while cursor.saturating_add(2) <= cardinals.len() {
        let width = cardinals[cursor];
        let height = cardinals[cursor + 1];
        cursor += 2;
        let count = usize::try_from(u64::from(width) * u64::from(height)).ok()?;
        if cursor.saturating_add(count) > cardinals.len() {
            // Truncated final candidate (property longer than the request cap).
            cursor = cardinals.len();
            break;
        }
        if width != 0 && height != 0 && width <= MAX_ICON_EDGE && height <= MAX_ICON_EDGE {
            let area = u64::from(width) * u64::from(height);
            let best_area = best.as_ref().map_or(0, |image: &IconImage| {
                u64::from(image.width) * u64::from(image.height)
            });
            if area >= best_area {
                best = Some(IconImage {
                    width,
                    height,
                    argb: cardinals[cursor..cursor + count].to_vec(),
                });
            }
        }
        cursor += count;
    }
    if cursor != cardinals.len() {
        return None;
    }
    best.filter(|image| !image.argb.is_empty())
}

/// Area-filtered scale into a square titlebar slot, alpha preserved.
///
/// EWMH `_NET_WM_ICON` usually carries a large source (up to 256 or 512 px) for a
/// 16 px slot; nearest-neighbour sampling dropped most texels and made the titlebar
/// icon grainy. The shared premultiplied-aware area filter downscales cleanly and
/// keeps exact texels for integer upscales.
pub fn scale_icon_to_slot(icon: &IconImage, slot: u32) -> Option<IconImage> {
    if slot == 0 || icon.width == 0 || icon.height == 0 {
        return None;
    }
    let mut rgba = Vec::with_capacity(icon.argb.len() * 4);
    for pixel in &icon.argb {
        rgba.extend_from_slice(&[
            ((pixel >> 16) & 0xff) as u8,
            ((pixel >> 8) & 0xff) as u8,
            (pixel & 0xff) as u8,
            ((pixel >> 24) & 0xff) as u8,
        ]);
    }
    let source = flamewm_image_core::RgbaImage::from_rgba8(icon.width, icon.height, rgba)?;
    let scaled = flamewm_image_core::scale::scale_rgba(
        &source,
        slot,
        slot,
        flamewm_image_core::scale::ScaleFilter::Area,
    )?;
    let mut argb = Vec::with_capacity(scaled.pixels.len() / 4);
    for pixel in scaled.pixels.as_chunks::<4>().0 {
        argb.push(
            (u32::from(pixel[3]) << 24)
                | (u32::from(pixel[0]) << 16)
                | (u32::from(pixel[1]) << 8)
                | u32::from(pixel[2]),
        );
    }
    Some(IconImage {
        width: slot,
        height: slot,
        argb,
    })
}

/// Corner radius of the app-icon squircle, as a fraction of the slot edge (Tahoe app icons).
pub const ICON_SQUIRCLE_RADIUS_PERMILLE: u32 = 220;

/// Clip an app icon to a rounded squircle, antialiased on the edge.
///
/// Coverage comes from the signed distance to a rounded square of radius `22%` of the edge and
/// multiplies the existing alpha. Square or antialiased-square tiles lose their sharp corners;
/// round or inset artwork lies inside the squircle and is left unchanged.
pub fn squircle_mask_opaque_tile(argb: &mut [u32], width: u32, height: u32) {
    let (w, h) = (width as usize, height as usize);
    if w == 0 || h == 0 || argb.len() != w * h {
        return;
    }
    let edge = w.min(h) as f32;
    let half = edge / 2.0;
    let radius = edge * ICON_SQUIRCLE_RADIUS_PERMILLE as f32 / 1000.0;
    let inner = half - radius;
    for y in 0..h {
        for x in 0..w {
            let qx = (x as f32 + 0.5 - half).abs() - inner;
            let qy = (y as f32 + 0.5 - half).abs() - inner;
            let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
            let distance = outside + qx.max(qy).min(0.0) - radius;
            let coverage = (0.5 - distance).clamp(0.0, 1.0);
            let pixel = &mut argb[y * w + x];
            let a = *pixel >> 24;
            let masked = (a as f32 * coverage).round() as u32;
            *pixel = (*pixel & 0x00ff_ffff) | (masked << 24);
        }
    }
}

/// Straight RGBA8 raster for a native `_NET_WM_ICON` selection, scaled into
/// the square titlebar slot (canonical blit input for `blit_rgba`).
#[must_use]
pub fn native_icon_rgba(icon: &IconImage, slot: u32) -> Option<flamewm_image_core::RgbaImage> {
    let mut scaled = scale_icon_to_slot(icon, slot)?;
    squircle_mask_opaque_tile(&mut scaled.argb, scaled.width, scaled.height);
    let mut pixels = Vec::with_capacity(scaled.argb.len() * 4);
    for pixel in &scaled.argb {
        pixels.push(((pixel >> 16) & 0xff) as u8);
        pixels.push(((pixel >> 8) & 0xff) as u8);
        pixels.push((pixel & 0xff) as u8);
        pixels.push(((pixel >> 24) & 0xff) as u8);
    }
    flamewm_image_core::RgbaImage::from_rgba8(scaled.width, scaled.height, pixels)
}
