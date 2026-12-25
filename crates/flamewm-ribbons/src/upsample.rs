//! Exact bilinear expansion for the power-of-two Ribbons render targets.
//!
//! Each channel occupies a 16-bit lane. With factors 2 and 4 the largest
//! weighted sum is 255 * 8 * 8, so arithmetic cannot carry between lanes.

#[derive(Debug, Default)]
pub(crate) struct Upsampler {
    y: Vec<(usize, usize, u16)>,
    packed: Vec<u64>,
    row: Vec<u64>,
    factor: usize,
}

impl Upsampler {
    pub(crate) fn render(
        &mut self,
        low: &[[u8; 3]],
        (lw, lh): (usize, usize),
        (w, h): (usize, usize),
        factor: usize,
        order: [usize; 3],
        out: &mut [u8],
    ) {
        debug_assert!(matches!(factor, 2 | 4));
        if self.factor != factor || self.y.len() != h {
            self.factor = factor;
            fixed_taps(h, lh, factor, &mut self.y);
        }
        self.packed.clear();
        self.packed.extend(low.iter().map(|p| {
            u64::from(p[order[0]]) | (u64::from(p[order[1]]) << 16) | (u64::from(p[order[2]]) << 32)
        }));
        self.row.resize(lw, 0);
        let denominator = (2 * factor) as u64;
        for (dst, &(ya, yb, ty)) in out.chunks_exact_mut(w * 4).zip(&self.y) {
            let (a, b) = (
                &self.packed[ya * lw..(ya + 1) * lw],
                &self.packed[yb * lw..(yb + 1) * lw],
            );
            let ty = u64::from(ty);
            for ((v, &a), &b) in self.row.iter_mut().zip(a).zip(b) {
                *v = a * (denominator - ty) + b * ty;
            }
            if factor == 2 {
                expand_row(dst, &self.row, [1, 3], 4, 4);
            } else {
                expand_row(dst, &self.row, [1, 3, 5, 7], 8, 6);
            }
        }
    }
}

/// Between adjacent source centres the weights repeat. Process each pair once,
/// without a per-pixel index table or a branch for clamped edge pixels.
fn expand_row<const K: usize>(
    dst: &mut [u8],
    row: &[u64],
    weights: [u64; K],
    den: u64,
    shift: u32,
) {
    let pixels = dst.as_chunks_mut::<4>().0;
    let first = (K / 2).min(pixels.len());
    let round = ((den * den) / 2) * 0x0001_0001_0001;
    let write = |pixel: &mut [u8; 4], value: u64| {
        let v = value + round;
        *pixel = [
            (v >> shift) as u8,
            (v >> (16 + shift)) as u8,
            (v >> (32 + shift)) as u8,
            255,
        ];
    };
    for p in &mut pixels[..first] {
        write(p, row[0] * den);
    }
    let mut written = first;
    for pair in row.windows(2) {
        let count = K.min(pixels.len() - written);
        for (pixel, &weight) in pixels[written..written + count].iter_mut().zip(&weights) {
            write(pixel, pair[0] * (den - weight) + pair[1] * weight);
        }
        written += count;
        if written == pixels.len() {
            return;
        }
    }
    for p in &mut pixels[written..] {
        write(p, row[row.len() - 1] * den);
    }
}

fn fixed_taps(out: usize, source: usize, factor: usize, taps: &mut Vec<(usize, usize, u16)>) {
    let denominator = 2 * factor;
    taps.clear();
    taps.extend((0..out).map(|i| {
        let pos = (2 * i + 1)
            .saturating_sub(factor)
            .min((source - 1) * denominator);
        let a = pos / denominator;
        (a, (a + 1).min(source - 1), (pos % denominator) as u16)
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_expansion_matches_float_bilinear_at_edges_and_odd_sizes() {
        for (w, h) in [(1usize, 1usize), (7, 5), (16, 12), (29, 20)] {
            for factor in [2, 4] {
                let (lw, lh) = (w.div_ceil(factor), h.div_ceil(factor));
                let low: Vec<[u8; 3]> = (0..lw * lh)
                    .map(|i| [(i * 31) as u8, (i * 73 + 19) as u8, (i * 11 + 231) as u8])
                    .collect();
                for order in [[0, 1, 2], [2, 1, 0]] {
                    let mut out = vec![0; w * h * 4];
                    Upsampler::default().render(&low, (lw, lh), (w, h), factor, order, &mut out);
                    let tap = |i: usize, n: usize| {
                        let p = ((i as f32 + 0.5) / factor as f32 - 0.5).clamp(0.0, (n - 1) as f32);
                        let a = p.floor() as usize;
                        (a, (a + 1).min(n - 1), p - a as f32)
                    };
                    for y in 0..h {
                        let (ya, yb, ty) = tap(y, lh);
                        for x in 0..w {
                            let (xa, xb, tx) = tap(x, lw);
                            for (channel, &src) in order.iter().enumerate() {
                                let a = (1.0 - ty) * f32::from(low[ya * lw + xa][src])
                                    + ty * f32::from(low[yb * lw + xa][src]);
                                let b = (1.0 - ty) * f32::from(low[ya * lw + xb][src])
                                    + ty * f32::from(low[yb * lw + xb][src]);
                                assert_eq!(
                                    out[(y * w + x) * 4 + channel],
                                    ((1.0 - tx) * a + tx * b + 0.5) as u8
                                );
                            }
                            assert_eq!(out[(y * w + x) * 4 + 3], 255);
                        }
                    }
                }
            }
        }
    }
}
