#[cfg(test)]
mod cases {
    use super::super::*;
    use std::time::{Duration, Instant};

    fn solid(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
        rgba.repeat(width as usize * height as usize)
    }

    fn rect(x: i32, y: i32, width: u32, height: u32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    fn pixel_at(pixels: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
        let i = (y as usize * width as usize + x as usize) * 4;
        [pixels[i], pixels[i + 1], pixels[i + 2], pixels[i + 3]]
    }

    fn noisy(width: u32, height: u32) -> Vec<u8> {
        let mut seed = 0x9e37_79b9u32;
        (0..width * height * 4)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 24) as u8
            })
            .collect()
    }

    #[test]
    fn radius_zero_is_bit_exact_no_op() {
        let original = noisy(17, 9);
        for radius in [0.0f32, 0.49, -3.0] {
            let mut pixels = original.clone();
            gaussian_blur_rgba(&mut pixels, 17, 9, radius).unwrap();
            assert_eq!(pixels, original, "radius {radius}");
        }
    }

    #[test]
    fn constant_colour_is_unchanged_for_any_radius() {
        for rgba in [[200, 100, 50, 255], [200, 100, 50, 128], [0, 0, 0, 0]] {
            for radius in [0.5f32, 3.0, 6.5, 9.0, 11.0, 12.5, 24.0, 40.0, 64.0] {
                let mut pixels = solid(37, 29, rgba);
                gaussian_blur_rgba(&mut pixels, 37, 29, radius).unwrap();
                assert!(
                    pixels.as_chunks::<4>().0.iter().all(|p| *p == rgba),
                    "rgba {rgba:?} radius {radius}"
                );
            }
        }
    }

    #[test]
    fn single_white_pixel_spreads_symmetrically_and_conserves_mass() {
        const N: usize = 61;
        let c = N / 2;
        let red = |x: usize, y: usize| (y * N + x) * 4;
        for radius in [4.0f32, 8.0] {
            // Float work buffer, checked before u8 quantisation.
            let mut scratch = BlurScratch::new();
            scratch.work = vec![0.0; N * N * 4];
            for i in 0..N * N {
                scratch.work[i * 4 + 3] = 255.0;
            }
            scratch.work[red(c, c)] = 255.0;

            blur_boxes(
                &mut scratch.work,
                &mut scratch.line,
                &mut scratch.band,
                N,
                N,
                radius / 2.0,
            );
            let work = &scratch.work;

            let total: f64 = (0..N * N).map(|i| f64::from(work[i * 4])).sum();
            assert!(
                (total / 255.0 - 1.0).abs() < 0.01,
                "mass {total} radius {radius}"
            );
            let peak = work[red(c, c)];
            assert!(peak < 255.0 && peak > 0.0, "peak {peak} radius {radius}");
            for d in 1..=c {
                let left = work[red(c - d, c)];
                let right = work[red(c + d, c)];
                let up = work[red(c, c - d)];
                let down = work[red(c, c + d)];
                assert!((left - right).abs() < 1e-2, "horizontal symmetry d={d}");
                assert!((up - down).abs() < 1e-2, "vertical symmetry d={d}");
                assert!((left - up).abs() < 1e-2, "transpose symmetry d={d}");
                let inner = work[red(c + d - 1, c)];
                assert!(
                    right <= inner + 1e-3,
                    "monotone falloff d={d} radius {radius}"
                );
            }
        }
    }

    #[test]
    fn edge_clamping_keeps_white_half_white_at_border() {
        const W: u32 = 64;
        const H: u32 = 8;
        let mut pixels = Vec::with_capacity((W * H * 4) as usize);
        for _ in 0..H {
            for x in 0..W {
                let v = if x < W / 2 { 255 } else { 0 };
                pixels.extend_from_slice(&[v, v, v, 255]);
            }
        }
        gaussian_blur_rgba(&mut pixels, W, H, 8.0).unwrap();
        for y in 0..H {
            assert_eq!(
                pixel_at(&pixels, W, 0, y),
                [255, 255, 255, 255],
                "left border row {y}"
            );
            assert_eq!(
                pixel_at(&pixels, W, W - 1, y),
                [0, 0, 0, 255],
                "right border row {y}"
            );
        }
    }

    #[test]
    fn transparent_pixels_do_not_bleed_black() {
        const N: u32 = 32;
        let mut pixels = Vec::with_capacity((N * N * 4) as usize);
        for _ in 0..N {
            for x in 0..N {
                if x < N / 2 {
                    pixels.extend_from_slice(&[255, 255, 255, 255]);
                } else {
                    pixels.extend_from_slice(&[0, 0, 0, 0]);
                }
            }
        }
        gaussian_blur_rgba(&mut pixels, N, N, 4.0).unwrap();
        let mut seen_translucent = false;
        for x in N / 2..N / 2 + 4 {
            let p = pixel_at(&pixels, N, x, N / 2);
            if p[3] > 0 {
                seen_translucent = true;
                assert!(
                    p[0] >= 250 && p[1] >= 250 && p[2] >= 250,
                    "bleed at x={x}: {p:?}"
                );
            }
        }
        assert!(
            seen_translucent,
            "expected translucent pixels next to the edge"
        );
    }

    #[test]
    fn blur_is_deterministic() {
        let original = noisy(73, 41);
        for radius in [2.0f32, 9.0, 20.0, 50.0] {
            let mut first = original.clone();
            let mut second = original.clone();
            gaussian_blur_rgba(&mut first, 73, 41, radius).unwrap();
            gaussian_blur_rgba(&mut second, 73, 41, radius).unwrap();
            assert_eq!(first, second, "radius {radius}");
        }
    }

    #[test]
    fn scratch_reuse_matches_fresh_allocation() {
        let original = noisy(40, 30);
        let mut scratch = BlurScratch::new();
        let mut reused = original.clone();
        gaussian_blur_rgba_with(&mut scratch, &mut reused, 40, 30, 20.0).unwrap();
        let mut fresh = original.clone();
        gaussian_blur_rgba(&mut fresh, 40, 30, 20.0).unwrap();
        assert_eq!(reused, fresh);
    }

    #[test]
    fn invalid_arguments_are_rejected() {
        let mut short = vec![0u8; 10];
        assert_eq!(
            gaussian_blur_rgba(&mut short, 2, 2, 4.0),
            Err(BlurError::BufferLength {
                expected: 16,
                actual: 10
            })
        );
        let mut empty = Vec::new();
        assert_eq!(
            gaussian_blur_rgba(&mut empty, 0, 4, 4.0),
            Err(BlurError::ZeroDimension)
        );
        let mut wide = vec![0u8; 4097 * 4];
        assert_eq!(gaussian_blur_rgba(&mut wide, 4097, 1, 4.0), Ok(()));
        let mut px = vec![0u8; 4];
        assert_eq!(
            gaussian_blur_rgba(&mut px, 1, 1, f32::NAN),
            Err(BlurError::InvalidRadius)
        );
        assert_eq!(
            gaussian_blur_rgba(&mut px, 1, 1, 65.0),
            Err(BlurError::RadiusTooLarge)
        );
    }

    #[test]
    fn frosted_backdrop_with_matches_allocating_variant() {
        let src = RgbaImage::from_rgba8(40, 30, noisy(40, 30)).unwrap();
        let crop = rect(-5, 3, 25, 20);
        let mut scratch = BlurScratch::new();
        for radius in [0.0f32, 2.0, 9.0, 20.0] {
            let fresh = frosted_backdrop(&src, crop, radius, Some([10, 20, 30, 100]));
            let reused =
                frosted_backdrop_with(&mut scratch, &src, crop, radius, Some([10, 20, 30, 100]));
            assert_eq!(fresh.pixels, reused.pixels, "radius {radius}");
            assert_eq!((fresh.width, fresh.height), (reused.width, reused.height));
        }
    }

    #[test]
    fn frosted_backdrop_dirty_scratch_matches_fresh() {
        let src = RgbaImage::from_rgba8(40, 30, noisy(40, 30)).unwrap();
        let crop = rect(2, 1, 17, 11);
        let mut scratch = BlurScratch::new();
        // Leave a large, non-zero padded buffer behind so reuse must re-zero it.
        let _ = frosted_backdrop_with(&mut scratch, &src, rect(0, 0, 40, 30), 20.0, None);
        let fresh = frosted_backdrop(&src, crop, 6.0, None);
        let reused = frosted_backdrop_with(&mut scratch, &src, crop, 6.0, None);
        assert_eq!(fresh.pixels, reused.pixels);
    }

    #[test]
    fn frosted_backdrop_crops_with_edge_clamping() {
        let src = RgbaImage::from_rgba8(8, 8, solid(8, 8, [255, 255, 255, 255])).unwrap();
        let out = frosted_backdrop(&src, rect(-4, -4, 6, 6), 6.0, None);
        assert_eq!((out.width, out.height), (6, 6));
        assert!(
            out.pixels
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| *p == [255, 255, 255, 255])
        );
    }

    #[test]
    fn frosted_backdrop_crops_region_without_blur() {
        let mut pixels = Vec::new();
        for y in 0..4u8 {
            for x in 0..4u8 {
                pixels.extend_from_slice(&[x * 10, y * 10, 0, 255]);
            }
        }
        let src = RgbaImage::from_rgba8(4, 4, pixels).unwrap();
        let out = frosted_backdrop(&src, rect(1, 2, 2, 1), 0.0, None);
        assert_eq!(out.pixels, vec![10, 20, 0, 255, 20, 20, 0, 255]);
    }

    #[test]
    fn frosted_backdrop_tint_composites_over() {
        let src = RgbaImage::from_rgba8(2, 2, solid(2, 2, [255, 255, 255, 255])).unwrap();
        let out = frosted_backdrop(&src, rect(0, 0, 2, 2), 0.0, Some([0, 0, 0, 128]));
        for p in out.pixels.as_chunks::<4>().0 {
            assert!((i32::from(p[0]) - 127).abs() <= 1, "{p:?}");
            assert_eq!(p[3], 255);
        }
    }

    /// Byte-exactness oracle; see `oracle.rs`.
    mod oracle;

    /// Per-channel difference between two equal-size RGBA8 buffers: (mean, max).
    fn abs_diff(a: &[u8], b: &[u8]) -> (f64, u8) {
        assert_eq!(a.len(), b.len());
        let mut sum = 0u64;
        let mut max = 0u8;
        for (x, y) in a.iter().zip(b) {
            let d = x.abs_diff(*y);
            sum += u64::from(d);
            max = max.max(d);
        }
        (sum as f64 / a.len() as f64, max)
    }

    #[test]
    fn gaussian_blur_matches_previous_implementation() {
        let mut scratch = BlurScratch::new();
        for (w, h) in [(61u32, 9u32), (37, 29), (13, 7), (1280, 31), (1, 1)] {
            let original = noisy(w, h);
            // Full-resolution tier: bit-identical to the previous implementation.
            for radius in [3.0f32, 6.0] {
                let mut expected = original.clone();
                oracle::gaussian_blur_rgba(&mut expected, w, h, radius).unwrap();
                let mut got = original.clone();
                gaussian_blur_rgba_with(&mut scratch, &mut got, w, h, radius).unwrap();
                assert_eq!(got, expected, "{w}x{h} radius {radius}");
            }
            // Downscaled tiers (2x above 6, 4x above 12) on white noise, the worst case for a
            // downscale: bounded difference. Smooth content is held to 1.5 in the gradient test.
            for radius in [9.0f32, 12.0, 13.0, 19.0, 24.0] {
                let mut expected = original.clone();
                oracle::gaussian_blur_rgba(&mut expected, w, h, radius).unwrap();
                let mut got = original.clone();
                gaussian_blur_rgba_with(&mut scratch, &mut got, w, h, radius).unwrap();
                // A 13x7 image is all edge; the bound is for images with real area.
                if w * h >= 512 {
                    let (mean, max) = abs_diff(&got, &expected);
                    assert!(mean < 4.0, "{w}x{h} radius {radius}: mean {mean}");
                    assert!(max <= 128, "{w}x{h} radius {radius}: max {max}");
                }
            }
        }
    }

    #[test]
    fn blur_of_a_gradient_stays_within_tolerance_of_previous_implementation() {
        let (w, h) = (480u32, 270u32);
        let mut original = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let v = ((x * 255 / (w - 1)) ^ (y * 255 / (h - 1))) as u8;
                original.extend_from_slice(&[
                    v,
                    (x * 255 / (w - 1)) as u8,
                    (y * 255 / (h - 1)) as u8,
                    255,
                ]);
            }
        }
        let mut scratch = BlurScratch::new();
        for radius in [12.0f32, 24.0] {
            let mut expected = original.clone();
            oracle::gaussian_blur_rgba(&mut expected, w, h, radius).unwrap();
            let mut got = original.clone();
            gaussian_blur_rgba_with(&mut scratch, &mut got, w, h, radius).unwrap();
            let (mean, max) = abs_diff(&got, &expected);
            assert!(mean < 1.5, "radius {radius}: mean {mean}");
            assert!(max <= 16, "radius {radius}: max {max}");
        }
    }

    #[test]
    fn energy_is_preserved_within_one_percent_on_downscaled_tiers() {
        const N: u32 = 96;
        let mut pixels = solid(N, N, [0, 0, 0, 255]);
        for y in 33..63u32 {
            for x in 33..63u32 {
                let i = ((y * N + x) * 4) as usize;
                pixels[i..i + 3].fill(255);
            }
        }
        let total: u64 = pixels
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| u64::from(p[0]))
            .sum();
        for radius in [8.0f32, 12.0, 20.0] {
            let mut blurred = pixels.clone();
            gaussian_blur_rgba(&mut blurred, N, N, radius).unwrap();
            let after: u64 = blurred
                .as_chunks::<4>()
                .0
                .iter()
                .map(|p| u64::from(p[0]))
                .sum();
            let error = (after as f64 - total as f64).abs() / total as f64;
            assert!(error < 0.01, "radius {radius}: energy error {error}");
        }
    }

    #[test]
    fn downscaled_tiers_keep_white_half_white_at_border() {
        const W: u32 = 96;
        const H: u32 = 8;
        let mut pixels = Vec::with_capacity((W * H * 4) as usize);
        for _ in 0..H {
            for x in 0..W {
                let v = if x < W / 2 { 255 } else { 0 };
                pixels.extend_from_slice(&[v, v, v, 255]);
            }
        }
        for radius in [9.0f32, 16.0] {
            let mut blurred = pixels.clone();
            gaussian_blur_rgba(&mut blurred, W, H, radius).unwrap();
            for y in 0..H {
                assert_eq!(
                    pixel_at(&blurred, W, 0, y),
                    [255, 255, 255, 255],
                    "r{radius} left {y}"
                );
                assert_eq!(
                    pixel_at(&blurred, W, W - 1, y),
                    [0, 0, 0, 255],
                    "r{radius} right {y}"
                );
            }
        }
    }

    #[test]
    fn frosted_backdrop_matches_previous_implementation() {
        let src = RgbaImage::from_rgba8(41, 23, noisy(41, 23)).unwrap();
        let crops = [
            rect(-5, 3, 25, 13),
            rect(30, -7, 11, 31),
            rect(0, 0, 41, 23),
            rect(3, 2, 1, 1),
        ];
        let mut scratch = BlurScratch::new();
        for crop in crops {
            for radius in [0.0f32, 3.0, 6.0, 12.0, 13.0, 19.0, 24.0] {
                for tint in [None, Some([10, 20, 30, 100])] {
                    let expected = oracle::frosted_backdrop(&src, crop, radius, tint);
                    let got = frosted_backdrop_with(&mut scratch, &src, crop, radius, tint);
                    assert_eq!((got.width, got.height), (expected.width, expected.height));
                    if radius <= 6.0 {
                        assert_eq!(
                            got.pixels, expected.pixels,
                            "crop {crop:?} radius {radius} tint {tint:?}"
                        );
                    } else {
                        let (mean, max) = abs_diff(&got.pixels, &expected.pixels);
                        assert!(
                            mean < 1.5 && max <= 16,
                            "crop {crop:?} radius {radius}: {mean} {max}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn scratch_capacity_tracks_current_request_and_releases() {
        let mut scratch = BlurScratch::new();
        let mut big = noisy(1280, 31);
        // Full-resolution tier: the big request sizes `work`.
        gaussian_blur_rgba_with(&mut scratch, &mut big, 1280, 31, 3.0).unwrap();
        assert!(scratch.work.capacity() >= 1280 * 31 * 4);

        let mut small = noisy(16, 16);
        gaussian_blur_rgba_with(&mut scratch, &mut small, 16, 16, 3.0).unwrap();
        assert!(scratch.work.capacity() <= 2 * 16 * 16 * 4 + SHRINK_SLACK);

        let mut again = noisy(16, 16);
        gaussian_blur_rgba_with(&mut scratch, &mut again, 16, 16, 3.0).unwrap();
        let settled = scratch.work.capacity();
        gaussian_blur_rgba_with(&mut scratch, &mut again, 16, 16, 3.0).unwrap();
        assert_eq!(scratch.work.capacity(), settled);

        scratch.release();
        assert_eq!(scratch.work.capacity(), 0);
        assert_eq!(scratch.line.capacity(), 0);
        assert_eq!(scratch.band.capacity(), 0);
        assert_eq!(scratch.down.capacity(), 0);
    }

    #[test]
    fn fit_f32_preserves_overwritten_scratch_instead_of_zeroing_it() {
        let mut buffer = vec![3.0_f32; 16];
        fit_f32(&mut buffer, 16);
        assert_eq!(buffer, vec![3.0; 16]);
        fit_f32(&mut buffer, 4);
        assert_eq!(buffer, vec![3.0; 4]);
        fit_f32(&mut buffer, 8);
        assert_eq!(&buffer[..4], &[3.0; 4]);
        assert_eq!(&buffer[4..], &[0.0; 4]);
    }

    #[test]
    fn release_if_over_budget_keeps_useful_small_scratch() {
        let mut scratch = BlurScratch::new();
        scratch.work = vec![1.0; 100_000];
        scratch.down = vec![2.0; 32];
        scratch.line = vec![3.0; 128];
        scratch.band = vec![4.0; 128];
        scratch.taps = vec![(0, 0, 0.5); 8];
        scratch.release_if_over_budget(4096);
        assert_eq!(scratch.work.capacity(), 0);
        assert!(scratch.down.capacity() >= 32);
        assert!(scratch.line.capacity() >= 128);
        assert!(scratch.band.capacity() >= 128);
        assert!(scratch.taps.capacity() >= 8);
    }

    #[test]
    fn release_if_over_budget_preserves_output_and_small_scratch_reuse() {
        let original = noisy(128, 64);
        let mut scratch = BlurScratch::new();
        let mut actual = original.clone();
        gaussian_blur_rgba_with(&mut scratch, &mut actual, 128, 64, 3.0).unwrap();
        let expected = actual.clone();
        // 128*64*4 floats alone exceed this budget. Releasing scratch
        // after emitting pixels must not alter the result.
        scratch.release_if_over_budget(1024);
        assert_eq!(scratch.work.capacity(), 0);
        assert_eq!(scratch.down.capacity(), 0);
        assert_eq!(actual, expected);

        let mut again = original;
        gaussian_blur_rgba_with(&mut scratch, &mut again, 128, 64, 3.0).unwrap();
        assert_eq!(again, expected);
        let settled = scratch.work.capacity();
        scratch.release_if_over_budget(1_048_576);
        assert_eq!(scratch.work.capacity(), settled);
    }

    #[test]
    fn pass_table_downsample_matches_blur_stage_thresholds() {
        // Same thresholds as kernel::blur_factor: full resolution up to
        // HALF_DOWNSCALE_RADIUS, 2x up to DOWNSCALE_RADIUS, 4x above it.
        for (radius, expected) in [
            (0.5, 1),
            (6.0, 1),
            (6.01, 2),
            (12.0, 2),
            (12.01, 4),
            (64.0, 4),
        ] {
            assert_eq!(
                blur_pass_table(radius).downsample,
                expected,
                "radius {radius}"
            );
        }
    }

    #[test]
    fn pass_table_radii_match_the_kernel_used_to_blur() {
        for radius in [0.5f32, 3.0, 6.0, 6.5, 11.0, 12.0, 12.5, 24.0, 40.0, 64.0] {
            let table = blur_pass_table(radius);
            let expected_sigma = (radius / 2.0) / table.downsample as f32;
            assert_eq!(table.radii, box_radii(expected_sigma), "radius {radius}");
            assert!(
                table.radii.iter().all(|&r| r <= MAX_BLUR_RADIUS as usize),
                "radius {radius} radii {:?}",
                table.radii
            );
        }
    }

    #[test]
    fn pass_table_counts_passes_and_caps_radius_work() {
        for radius in [0.5f32, 3.0, 6.5, 12.5, 24.0, 64.0] {
            let table = blur_pass_table(radius);
            assert_eq!(
                table.separable_passes(),
                table.radii.iter().filter(|&&r| r != 0).count() * 2
            );
            assert_eq!(
                table.resample_passes(),
                if table.downsample == 1 { 0 } else { 2 }
            );
            // Per-frame work is bounded: at most six separable passes and two
            // resampling passes regardless of radius.
            assert!(table.separable_passes() <= 6, "radius {radius}");
            assert!(table.resample_passes() <= 2, "radius {radius}");
        }
    }

    #[test]
    #[ignore = "timing; run with --release --include-ignored --nocapture"]
    fn timing_1920x1080_frosted_blur() {
        const W: u32 = 1920;
        const H: u32 = 1080;
        let base = noisy(W, H);
        let mut scratch = BlurScratch::new();
        for radius in [8.0f32, 24.0, 48.0] {
            let mut samples: Vec<Duration> = Vec::new();
            for iteration in 0..33 {
                let mut buf = base.clone();
                let start = Instant::now();
                gaussian_blur_rgba_with(&mut scratch, &mut buf, W, H, radius).unwrap();
                let elapsed = start.elapsed();
                if iteration >= 3 {
                    samples.push(elapsed);
                }
            }
            samples.sort();
            let p50 = samples[samples.len() / 2];
            let p95 = samples[samples.len() * 95 / 100];
            println!("blur 1920x1080 radius {radius}: p50 {p50:?} p95 {p95:?}");
        }
    }

    mod harness {
        include!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../scripts/lib/bench.rs"
        ));
    }

    /// Full-resolution radius, where every variant is byte-exact, including the float oracle.
    type Blur = fn(&mut BlurScratch, &mut [u8], u32, u32);

    const BENCH_RADIUS: f32 = 4.0;

    fn blur_current(scratch: &mut BlurScratch, px: &mut [u8], w: u32, h: u32) {
        gaussian_blur_rgba_with(scratch, px, w, h, BENCH_RADIUS).unwrap();
    }

    #[test]
    #[ignore = "benchmark"]
    fn bench_blur_variants() {
        let variants: [(&str, Blur); 11] = [
            ("current", blur_current),
            ("float_reference", |_, px, w, h| {
                oracle::gaussian_blur_rgba(px, w, h, BENCH_RADIUS).unwrap();
            }),
            ("fresh_scratch", |_, px, w, h| {
                blur_current(&mut BlurScratch::new(), px, w, h);
            }),
            ("allocating_wrapper", |_, px, w, h| {
                gaussian_blur_rgba(px, w, h, BENCH_RADIUS).unwrap();
            }),
            ("release_every_call", |scratch, px, w, h| {
                blur_current(scratch, px, w, h);
                scratch.release();
            }),
            ("release_over_1m", |scratch, px, w, h| {
                blur_current(scratch, px, w, h);
                scratch.release_if_over_budget(1_048_576);
            }),
            ("thread_local_scratch", |_, px, w, h| {
                thread_local! {
                    static LOCAL: std::cell::RefCell<BlurScratch> =
                        std::cell::RefCell::new(BlurScratch::new());
                }
                LOCAL.with_borrow_mut(|local| blur_current(local, px, w, h));
            }),
            ("mutex_scratch", |_, px, w, h| {
                static SHARED: std::sync::LazyLock<std::sync::Mutex<BlurScratch>> =
                    std::sync::LazyLock::new(|| std::sync::Mutex::new(BlurScratch::new()));
                blur_current(&mut SHARED.lock().unwrap(), px, w, h);
            }),
            ("worker_thread", |scratch, px, w, h| {
                std::thread::scope(|scope| {
                    scope.spawn(move || blur_current(scratch, px, w, h));
                });
            }),
            ("out_of_place", |scratch, px, w, h| {
                let mut out = px.to_vec();
                blur_current(scratch, &mut out, w, h);
                px.copy_from_slice(&out);
            }),
            ("sized_by_double_frame", |_, px, w, h| {
                let mut scratch = BlurScratch::new();
                let mut primer = vec![0u8; px.len() * 2];
                blur_current(&mut scratch, &mut primer, w, h * 2);
                blur_current(&mut scratch, px, w, h);
            }),
        ];
        for (w, h) in [(320u32, 240u32), (1920, 1080)] {
            let source = noisy(w, h);
            let mut scratch = BlurScratch::new();
            let mut expected = source.clone();
            blur_current(&mut scratch, &mut expected, w, h);
            let mut work = source.clone();
            for (name, blur) in variants {
                work.copy_from_slice(&source);
                blur(&mut scratch, &mut work, w, h);
                assert!(work == expected, "{name} {w}x{h}");
                harness::bench("blur", name, (w * h) as usize, || {
                    work.copy_from_slice(&source);
                    blur(&mut scratch, &mut work, w, h);
                    std::hint::black_box(&mut work);
                });
            }
        }
    }
}
