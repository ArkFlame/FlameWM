//! Pure ARGB32 helpers: straight RGBA8 -> premultiplied ARGB32.
//! The X11 upload path in `app/images.rs` uses [`scale_and_premultiply`] so the
//! cached depth-32 pixmap holds premultiplied content for PictOpOver.

/// Scale straight RGBA8, then premultiply to ARGB32.
///
/// Scaling filters premultiplied channels via [`resample_premultiplied_into`]
/// (area-average down, bilinear up), never nearest-neighbour.
pub fn scale_and_premultiply(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
) -> Vec<u32> {
    let mut out = Vec::new();
    scale_and_premultiply_into(&mut out, src, src_w, src_h, dst_w, dst_h);
    out
}

/// Same as [`scale_and_premultiply`], reusing `out`'s capacity for hot per-paint callers.
pub fn scale_and_premultiply_into(
    out: &mut Vec<u32>,
    src: &[u8],
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
) {
    let (sw, sh, dw, dh) = (src_w.max(1), src_h.max(1), dst_w.max(1), dst_h.max(1));
    out.clear();
    out.reserve((dw as usize) * (dh as usize));
    let premul_word = |r: u32, g: u32, b: u32, a: u32| {
        let prem = |c: u32| (c * a + 127) / 255;
        (a << 24) | (prem(r) << 16) | (prem(g) << 8) | prem(b)
    };
    if (sw, sh) == (dw, dh) {
        // Identity size: exact premultiply, no resampling (also keeps the
        // masked-premultiply reference byte-identical).
        for px in src
            .as_chunks::<4>()
            .0
            .iter()
            .take(sw as usize * sh as usize)
        {
            out.push(premul_word(
                u32::from(px[0]),
                u32::from(px[1]),
                u32::from(px[2]),
                u32::from(px[3]),
            ));
        }
        out.resize(dw as usize * dh as usize, 0);
        return;
    }
    // Filtered resample in premultiplied space (area-average down, bilinear
    // up): transparent texels contribute premultiplied zero, so no colour
    // halo bleeds across icon edges.
    resample_premultiplied_into(out, sw, sh, dw, dh, |x, y| {
        let off = (y as usize * sw as usize + x as usize) * 4;
        let px = src.get(off..off + 4).unwrap_or(&[0, 0, 0, 0]);
        let a = u32::from(px[3]);
        let prem = |c: u8| (u32::from(c) * a + 127) / 255;
        (a, prem(px[0]), prem(px[1]), prem(px[2]))
    });
}

/// Appends the one-dimensional resample taps for output index `dst` of `dst_len` from `src_len`
/// texels to `taps`. Downscaling uses exact area overlap (box filter) of the destination footprint;
/// upscaling uses bilinear interpolation between texel centres. Weights sum to 1.
fn push_axis_taps(taps: &mut Vec<(usize, f32)>, src_len: u32, dst_len: u32, dst: u32) {
    let (src, dst_len) = (src_len.max(1), dst_len.max(1));
    if dst_len > src {
        let center = (dst as f32 + 0.5) * src as f32 / dst_len as f32 - 0.5;
        if center <= 0.0 {
            taps.push((0, 1.0));
            return;
        }
        if center >= (src - 1) as f32 {
            taps.push(((src - 1) as usize, 1.0));
            return;
        }
        let base = center.floor();
        let frac = center - base;
        let first = base.clamp(0.0, (src - 1) as f32) as usize;
        let second = (first + 1).min((src - 1) as usize);
        if first == second || frac == 0.0 {
            taps.push((first, 1.0));
        } else {
            taps.push((first, 1.0 - frac));
            taps.push((second, frac));
        }
        return;
    }
    let scale = src as f32 / dst_len as f32;
    let start = dst as f32 * scale;
    let end = start + scale;
    let mut texel = start.floor() as usize;
    while (texel as f32) < end && texel < src as usize {
        let overlap = (texel as f32 + 1.0).min(end) - (texel as f32).max(start);
        if overlap > 0.0 {
            taps.push((texel, overlap / scale));
        }
        texel += 1;
    }
}

/// Resample taps for every output index along one axis, flattened: output `index` reads
/// `taps[spans[index]..spans[index + 1]]`. Two allocations per axis, however large the image.
struct AxisTaps {
    taps: Vec<(usize, f32)>,
    spans: Vec<usize>,
}

impl AxisTaps {
    fn new(src_len: u32, dst_len: u32) -> Self {
        let dst_len = dst_len.max(1);
        let mut taps = Vec::new();
        let mut spans = Vec::with_capacity(dst_len as usize + 1);
        spans.push(0);
        for dst in 0..dst_len {
            push_axis_taps(&mut taps, src_len, dst_len, dst);
            spans.push(taps.len());
        }
        Self { taps, spans }
    }

    fn get(&self, index: usize) -> &[(usize, f32)] {
        &self.taps[self.spans[index]..self.spans[index + 1]]
    }
}

/// Filtered resample of premultiplied pixels into ARGB32 words: area-average when
/// downscaling, bilinear when upscaling, separable per axis. Filtering premultiplied
/// channels (alpha included) keeps fully transparent texels' RGB from bleeding in as
/// a halo. `pixel(x, y)` returns premultiplied `(a, r, g, b)` in 0..=255 for source
/// texel `(x, y)`. Identity size is an exact copy through the rounding below.
pub fn resample_premultiplied_into(
    out: &mut Vec<u32>,
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    pixel: impl Fn(u32, u32) -> (u32, u32, u32, u32),
) {
    let (sw, sh, dw, dh) = (src_w.max(1), src_h.max(1), dst_w.max(1), dst_h.max(1));
    let stride = dw as usize;
    // Taps depend on one axis index only: build each axis once instead of
    // re-deriving them for every pixel.
    let x_taps = AxisTaps::new(sw, dw);
    let y_taps = AxisTaps::new(sh, dh);
    // Horizontal pass: sw -> dw, rows at source height, premultiplied f32 channels.
    let mut wide = vec![[0.0f32; 4]; stride * sh as usize];
    for y in 0..sh {
        for x in 0..stride {
            let mut acc = [0.0f32; 4];
            for &(sx, w) in x_taps.get(x) {
                let (a, r, g, b) = pixel(sx as u32, y);
                acc[0] += w * a as f32;
                acc[1] += w * r as f32;
                acc[2] += w * g as f32;
                acc[3] += w * b as f32;
            }
            wide[y as usize * stride + x] = acc;
        }
    }
    out.clear();
    out.reserve(stride * dh as usize);
    for y in 0..dh as usize {
        for x in 0..stride {
            let mut acc = [0.0f32; 4];
            for &(sy, w) in y_taps.get(y) {
                let px = wide[sy * stride + x];
                for ch in 0..4 {
                    acc[ch] += w * px[ch];
                }
            }
            let a = acc[0].round().clamp(0.0, 255.0) as u32;
            let chan = |v: f32| (v.round().clamp(0.0, 255.0) as u32).min(a);
            out.push((a << 24) | (chan(acc[1]) << 16) | (chan(acc[2]) << 8) | chan(acc[3]));
        }
    }
}

/// Premultiplies straight RGBA8 `src` (`width` x `height`, same size) into ARGB32 words in one
/// pass. Pixels where `keep(x, y)` is false become fully transparent (0), as if their alpha were
/// zeroed before a premultiply, which yields the same zero word.
pub fn premultiply_masked_into(
    out: &mut Vec<u32>,
    src: &[u8],
    width: u32,
    height: u32,
    keep: impl Fn(u32, u32) -> bool,
) {
    out.clear();
    out.reserve((width as usize).saturating_mul(height as usize));
    for y in 0..height {
        for x in 0..width {
            let off = (y as usize * width as usize + x as usize) * 4;
            // A short source must not panic: missing pixels stay transparent.
            let Some(px) = src.get(off..off + 4) else {
                out.push(0);
                continue;
            };
            let a = if keep(x, y) { u32::from(px[3]) } else { 0 };
            if a == 0 {
                out.push(0);
                continue;
            }
            let prem = |c: u32| (c * a + 127) / 255;
            let (r, g, b) = (u32::from(px[0]), u32::from(px[1]), u32::from(px[2]));
            out.push((a << 24) | (prem(r) << 16) | (prem(g) << 8) | prem(b));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgba_icon_channels_remain_in_argb_order_at_full_and_partial_alpha() {
        let rgba = [255, 0, 0, 255, 0, 0, 255, 128, 0, 255, 0, 0];
        assert_eq!(
            scale_and_premultiply(&rgba, 3, 1, 3, 1),
            vec![0xffff_0000, 0x8000_0080, 0x0000_0000]
        );
    }

    #[test]
    fn masked_single_pass_matches_zero_alpha_then_premultiply() {
        let (w, h) = (5u32, 4u32);
        let src: Vec<u8> = (0..(w * h * 4))
            .map(|i| (i.wrapping_mul(37).wrapping_add(i / 3)) as u8)
            .collect();
        let keep = |x: u32, y: u32| (x + 2 * y) % 3 != 0;
        // Reference: zero the masked alpha, then the two-step scale+premultiply.
        let mut zeroed = src.clone();
        for y in 0..h {
            for x in 0..w {
                if !keep(x, y) {
                    zeroed[((y * w + x) * 4 + 3) as usize] = 0;
                }
            }
        }
        let reference = scale_and_premultiply(&zeroed, w, h, w, h);
        let mut single = vec![0xDEAD_BEEF; 3];
        premultiply_masked_into(&mut single, &src, w, h, keep);
        assert_eq!(single, reference);
    }

    #[test]
    fn scale_down_averages_premultiplied_texels() {
        // The old nearest-neighbour contract was replaced by the area-average/bilinear resampler.
        let src = vec![255, 0, 0, 255, 0, 0, 255, 255];
        let out = scale_and_premultiply(&src, 2, 1, 1, 1);
        assert_eq!(out, vec![0xFF800080]);
    }

    #[test]
    fn scale_into_reused_buffer_matches_fresh_output() {
        let src = vec![10, 20, 30, 128, 255, 0, 0, 255, 0, 0, 0, 0, 1, 2, 3, 64];
        let fresh = scale_and_premultiply(&src, 2, 2, 3, 1);
        let mut reused = vec![0xDEAD_BEEF; 64];
        scale_and_premultiply_into(&mut reused, &src, 2, 2, 3, 1);
        assert_eq!(reused, fresh);
        scale_and_premultiply_into(&mut reused, &src, 2, 2, 3, 1);
        assert_eq!(reused, fresh);
    }
}
