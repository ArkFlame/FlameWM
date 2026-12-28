use flamewm_render_core::Color;

/// Pure SymbolicForeground math: eff_a = round(sa*fa/255),
/// premul channel = round(fg*eff_a/255). Testable without X.
pub(crate) fn symbolic_foreground_argb32(
    pixels: &[u8],
    src_w: u32,
    src_h: u32,
    width: u32,
    height: u32,
    fg: Color,
) -> Vec<u32> {
    let (sw, dh) = (src_w.max(1), height.max(1));
    let mut out = Vec::with_capacity((width.max(1) * dh) as usize);
    // Filtered resample (area-average down / bilinear up) of the premultiplied
    // foreground shape; nearest-neighbour dropped most source texels when a large
    // glyph/icon was shrunk to taskbar size.
    crate::native::image::resample_premultiplied_into(
        &mut out,
        src_w,
        src_h,
        width,
        height,
        |x, y| {
            let sa = u32::from(pixels[(y as usize * sw as usize + x as usize) * 4 + 3]);
            let eff_a = (sa * u32::from(fg.a) + 127) / 255;
            let prem = |c: u8| (u32::from(c) * eff_a + 127) / 255;
            (eff_a, prem(fg.r), prem(fg.g), prem(fg.b))
        },
    );
    out
}

/// Original-treatment ARGB32 words. A tint carries the group/node alpha (see `paint.rs`), applied
/// to the premultiplied channels so faded images match faded backgrounds and text.
pub(crate) fn original_argb32(
    pixels: &[u8],
    src_w: u32,
    src_h: u32,
    width: u32,
    height: u32,
    alpha: Option<Color>,
) -> Vec<u32> {
    // Filtered resample in premultiplied space (area-average down / bilinear up)
    // instead of nearest-neighbour: NN downscale of a large icon discarded most
    // texels, aliasing thin strokes and shifting colours.
    let sw = src_w.max(1);
    let mut words = Vec::with_capacity((width.max(1) * height.max(1)) as usize);
    crate::native::image::resample_premultiplied_into(
        &mut words,
        src_w,
        src_h,
        width,
        height,
        |x, y| {
            let off = (y as usize * sw as usize + x as usize) * 4;
            let a = u32::from(pixels[off + 3]);
            let prem = |c: u8| (u32::from(c) * a + 127) / 255;
            (
                a,
                prem(pixels[off]),
                prem(pixels[off + 1]),
                prem(pixels[off + 2]),
            )
        },
    );
    if let Some(alpha) = alpha.filter(|color| color.a < 255) {
        let scale = |channel: u32| (channel * u32::from(alpha.a) + 127) / 255;
        for word in &mut words {
            let [a, r, g, b] = [
                *word >> 24,
                (*word >> 16) & 0xff,
                (*word >> 8) & 0xff,
                *word & 0xff,
            ];
            *word = (scale(a) << 24) | (scale(r) << 16) | (scale(g) << 8) | scale(b);
        }
    }
    words
}
