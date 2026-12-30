//! Benchmarks for the rounded fills and the blur kernels. Run with `scripts/bench-areas`.

use super::*;
use std::hint::black_box;

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

fn rect(width: u32, height: u32, radius: u32) -> RoundedRect {
    RoundedRect {
        x: 0,
        y: 0,
        width,
        height,
        radius,
    }
}

type Fill = fn(&mut [u8], [u8; 4]);

fn fill_per_byte(span: &mut [u8], color: [u8; 4]) {
    for (index, byte) in span.iter_mut().enumerate() {
        *byte = color[index & 3];
    }
}

fn fill_chunks_copy(span: &mut [u8], color: [u8; 4]) {
    for pixel in span.chunks_exact_mut(4) {
        pixel.copy_from_slice(&color);
    }
}

fn fill_u32(span: &mut [u8], color: [u8; 4]) {
    let word = u32::from_ne_bytes(color);
    for pixel in span.as_chunks_mut::<4>().0 {
        *pixel = word.to_ne_bytes();
    }
}

fn fill_u64(span: &mut [u8], color: [u8; 4]) {
    let half = u64::from(u32::from_ne_bytes(color));
    let word = (half | (half << 32)).to_ne_bytes();
    let (pairs, rest) = span.as_chunks_mut::<8>();
    pairs.fill(word);
    rest.as_chunks_mut::<4>().0.fill(color);
}

fn fill_array32(span: &mut [u8], color: [u8; 4]) {
    let block: [u8; 32] = std::array::from_fn(|i| color[i & 3]);
    let (blocks, rest) = span.as_chunks_mut::<32>();
    for out in blocks {
        *out = block;
    }
    rest.as_chunks_mut::<4>().0.fill(color);
}

fn fill_block256(span: &mut [u8], color: [u8; 4]) {
    let block: [u8; 256] = std::array::from_fn(|i| color[i & 3]);
    for out in span.chunks_mut(256) {
        out.copy_from_slice(&block[..out.len()]);
    }
}

fn fill_page_template(span: &mut [u8], color: [u8; 4]) {
    let mut page = [0_u8; 4096];
    page.as_chunks_mut::<4>().0.fill(color);
    for out in span.chunks_mut(page.len()) {
        out.copy_from_slice(&page[..out.len()]);
    }
}

fn fill_doubling(span: &mut [u8], color: [u8; 4]) {
    if span.len() < 4 {
        return;
    }
    span[..4].copy_from_slice(&color);
    let mut done = 4;
    while done < span.len() {
        let take = done.min(span.len() - done);
        span.copy_within(..take, done);
        done += take;
    }
}

fn fill_threads4(span: &mut [u8], color: [u8; 4]) {
    let part = (span.len() / 4).div_ceil(4).max(1) * 4;
    std::thread::scope(|scope| {
        for chunk in span.chunks_mut(part) {
            scope.spawn(move || chunk.as_chunks_mut::<4>().0.fill(color));
        }
    });
}

#[test]
#[ignore = "benchmark"]
fn bench_solid_fill() {
    let solid = [20, 40, 60, 255];
    let variants: [(&str, Fill); 10] = [
        ("current", fill_span_solid),
        ("per_byte", fill_per_byte),
        ("chunks_copy", fill_chunks_copy),
        ("u32_pack", fill_u32),
        ("u64_pack", fill_u64),
        ("array32", fill_array32),
        ("block256_memcpy", fill_block256),
        ("page_template_memcpy", fill_page_template),
        ("doubling_memcpy", fill_doubling),
        ("threads4", fill_threads4),
    ];
    for pixels in [64_usize, 4096, 1920 * 1080] {
        let mut expected = vec![0u8; pixels * 4];
        fill_span_solid(&mut expected, solid);
        let mut span = vec![0u8; pixels * 4];
        for (name, fill) in variants {
            span.fill(0);
            fill(&mut span, solid);
            assert_eq!(span, expected, "{name} {pixels}");
            harness::bench("solid_fill", name, pixels, || {
                fill(&mut span, black_box(solid));
                black_box(&mut span);
            });
        }
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_translucent_fill() {
    for pixels in [64_usize, 4096, 1920 * 1080] {
        let mut span = vec![0u8; pixels * 4];
        harness::bench("translucent_fill", "lut", pixels, || {
            let luts = blend_luts(black_box([20, 40, 60, 140]), 140.0 / 255.0);
            blend_span(&mut span, &luts);
        });
        harness::bench("translucent_fill", "float_per_pixel", pixels, || {
            blend_span_direct(&mut span, black_box([20, 40, 60, 140]), 140.0 / 255.0);
        });
        harness::bench("translucent_fill", "integer_div255", pixels, || {
            let [r, g, b, a] = black_box([20_u32, 40, 60, 140]);
            let mix = |s: u32, d: u8| {
                let t = s * a + u32::from(d) * (255 - a) + 128;
                ((t + (t >> 8)) >> 8) as u8
            };
            for p in span.as_chunks_mut::<4>().0 {
                *p = [mix(r, p[0]), mix(g, p[1]), mix(b, p[2]), mix(255, p[3])];
            }
        });
        black_box(&span);
    }
}

/// The antialiased fill as it was before the interior spans used the blend tables.
fn aa_fill_direct(
    pixels: &mut [u8],
    width: u32,
    outer: RoundedRect,
    color: [u8; 4],
    edges: &mut HashMap<(u32, u32), [f64; EDGE_SAMPLES]>,
) {
    let x1 = i64::from(outer.width.min(width));
    for y in 0..i64::from(outer.height) {
        let Some(row) = aa_intervals(outer, y, edges) else {
            continue;
        };
        let mut cuts = [0i64; 2 + EDGE_SAMPLES * 4];
        cuts[1] = x1;
        let mut count = 2;
        for (a, b) in row {
            for edge in [a, b] {
                cuts[count] = (edge.floor() as i64).clamp(0, x1);
                cuts[count + 1] = (edge.ceil() as i64).clamp(0, x1);
                count += 2;
            }
        }
        cuts[..count].sort_unstable();
        for pair in cuts[..count].windows(2) {
            let (start, end) = (pair[0], pair[1]);
            if start == end {
                continue;
            }
            let left = start as f64;
            let coverage: f64 = row
                .iter()
                .map(|&(a, b)| (b.min(left + 1.0) - a.max(left)).max(0.0))
                .sum();
            let alpha = (f64::from(color[3]) * coverage / EDGE_SAMPLES as f64).round() as u8;
            if alpha == 0 {
                continue;
            }
            let base = y as usize * width as usize * 4;
            let span = &mut pixels[base + start as usize * 4..base + end as usize * 4];
            let covered = [color[0], color[1], color[2], alpha];
            if alpha == 255 {
                fill_span_solid(span, covered);
            } else {
                blend_span_direct(span, covered, f32::from(alpha) / 255.0);
            }
        }
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_rounded_fill() {
    for (width, height) in [(24_u32, 24_u32), (400, 600), (1920, 1080)] {
        let outer = rect(width, height, 12);
        let scale = (width * height) as usize;
        let mut frame = vec![30u8; scale * 4];
        let mut edges = HashMap::new();
        for (mix, color) in [("opaque", [20, 40, 60, 255]), ("alpha", [20, 40, 60, 140])] {
            let area = format!("rounded_fill_{mix}");
            harness::bench(&area, "aa_current", scale, || {
                let _ = fill_rounded_rect_aa(
                    &mut frame,
                    width,
                    height,
                    black_box(outer),
                    None,
                    color,
                    &mut edges,
                );
            });
            harness::bench(&area, "aa_direct_blend", scale, || {
                aa_fill_direct(&mut frame, width, black_box(outer), color, &mut edges);
            });
            harness::bench(&area, "hard_edged", scale, || {
                let _ =
                    fill_rounded_rect_cpu(&mut frame, width, height, black_box(outer), None, color);
            });
        }
        black_box(&frame);
    }
}

/// One horizontal running-sum box pass over every row, edges clamped.
fn box_rows(src: &[u8], dst: &mut [u8], width: usize, radius: usize) {
    let window = (2 * radius + 1) as u32;
    let scale = (1u32 << 16) / window;
    for (s, d) in src
        .chunks_exact(width * 4)
        .zip(dst.chunks_exact_mut(width * 4))
    {
        for c in 0..4 {
            let at = |x: isize| u32::from(s[x.clamp(0, width as isize - 1) as usize * 4 + c]);
            let r = radius as isize;
            let mut sum: u32 = (-r..=r).map(at).sum();
            for x in 0..width as isize {
                d[x as usize * 4 + c] = ((sum * scale + 0x8000) >> 16) as u8;
                sum = sum + at(x + r + 1) - at(x - r);
            }
        }
    }
}

/// Stack blur of every row: a triangular kernel kept as two running sums.
fn stack_rows(src: &[u8], dst: &mut [u8], width: usize, radius: usize) {
    let r = radius as isize;
    let scale = (1u64 << 24) / ((radius as u64 + 1) * (radius as u64 + 1));
    for (s, d) in src
        .chunks_exact(width * 4)
        .zip(dst.chunks_exact_mut(width * 4))
    {
        for c in 0..4 {
            let at = |x: isize| u64::from(s[x.clamp(0, width as isize - 1) as usize * 4 + c]);
            let mut sum: u64 = (-r..=r).map(|i| at(i) * (r + 1 - i.abs()) as u64).sum();
            let mut incoming: u64 = (1..=r + 1).map(at).sum();
            let mut outgoing: u64 = (-r..=0).map(at).sum();
            for x in 0..width as isize {
                d[x as usize * 4 + c] = ((sum * scale) >> 24) as u8;
                sum = sum + incoming - outgoing;
                incoming = incoming + at(x + r + 2) - at(x + 1);
                outgoing = outgoing + at(x + 1) - at(x - r);
            }
        }
    }
}

fn transpose(src: &[u8], dst: &mut [u8], width: usize, height: usize) {
    for y in 0..height {
        for x in 0..width {
            dst[(x * height + y) * 4..][..4].copy_from_slice(&src[(y * width + x) * 4..][..4]);
        }
    }
}

/// `passes` separable passes of `kernel`: rows, transpose, rows, transpose back.
fn separable(
    pixels: &mut [u8],
    scratch: &mut [u8],
    size: (usize, usize),
    radius: usize,
    passes: usize,
    kernel: fn(&[u8], &mut [u8], usize, usize),
) {
    let (width, height) = size;
    for _ in 0..passes {
        kernel(pixels, scratch, width, radius);
        transpose(scratch, pixels, width, height);
        kernel(pixels, scratch, height, radius);
        transpose(scratch, pixels, height, width);
    }
}

fn downsample_blur(pixels: &mut [u8], size: (usize, usize), radius: usize) {
    let (width, height) = size;
    let (w, h) = (width / 4, height / 4);
    let mut small = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            for c in 0..4 {
                let mut sum = 0u32;
                for dy in 0..4 {
                    for dx in 0..4 {
                        sum += u32::from(pixels[((y * 4 + dy) * width + x * 4 + dx) * 4 + c]);
                    }
                }
                small[(y * w + x) * 4 + c] = (sum / 16) as u8;
            }
        }
    }
    let mut scratch = vec![0u8; small.len()];
    separable(
        &mut small,
        &mut scratch,
        (w, h),
        (radius / 4).max(1),
        3,
        box_rows,
    );
    for y in 0..h * 4 {
        for x in 0..w * 4 {
            let from = ((y / 4) * w + x / 4) * 4;
            pixels[(y * width + x) * 4..][..4].copy_from_slice(&small[from..from + 4]);
        }
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_blur() {
    for (width, height) in [(320_u32, 240_u32), (640, 720), (1920, 1080)] {
        let size = (width as usize, height as usize);
        let scale = size.0 * size.1;
        let mut pixels: Vec<u8> = (0..scale * 4).map(|i| (i * 31 % 251) as u8).collect();
        let mut scratch = vec![0u8; pixels.len()];
        for radius in [8_usize, 24] {
            let area = format!("blur_r{radius}");
            let mut backend = SoftPixels::new();
            harness::bench(&area, "current_gaussian", scale, || {
                let _ = backend.blur_rgba(&mut pixels, width, height, radius as f32);
            });
            harness::bench(&area, "box_x3", scale, || {
                separable(&mut pixels, &mut scratch, size, radius / 2, 3, box_rows);
            });
            harness::bench(&area, "box_x1", scale, || {
                separable(&mut pixels, &mut scratch, size, radius, 1, box_rows);
            });
            harness::bench(&area, "stack", scale, || {
                separable(&mut pixels, &mut scratch, size, radius, 1, stack_rows);
            });
            harness::bench(&area, "downsample4_box_x3", scale, || {
                downsample_blur(&mut pixels, size, radius);
            });
        }
        black_box(&pixels);
    }
}
