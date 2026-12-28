use super::*;
use std::hint::black_box;
use std::time::Instant;

fn report(name: &str, pixels: usize, iters: usize, mut f: impl FnMut()) {
    for _ in 0..3 {
        f();
    }
    let start = Instant::now();
    for _ in 0..iters {
        f();
    }
    let ns = start.elapsed().as_nanos() as f64;
    println!(
        "KBENCH {name}: {:.3} ns/px",
        ns / (iters as f64 * pixels as f64)
    );
}

#[test]
#[ignore]
fn kernel_bench() {
    let (w, h) = (480_u32, 270_u32);
    let n = (w * h) as usize;
    let mut seed = 0x9e37_79b9_u32;
    let mut rnd = move || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed
    };
    let mask: Vec<u8> = (0..n)
        .map(|_| match rnd() % 4 {
            0 => 0,
            1 => 255,
            _ => (rnd() % 256) as u8,
        })
        .collect();
    let rgba: Vec<u8> = (0..n)
        .flat_map(|_| {
            let a = match rnd() % 4 {
                0 => 0,
                1 => 255,
                _ => (rnd() % 256) as u8,
            };
            [a / 2, a / 3, a / 5, a]
        })
        .collect();
    let mut frame = vec![0x40_u8; n * 4];
    let color = [200, 10, 90, 180];
    report("blend_mask_span", n, 200, || {
        blend_mask_span(black_box(&mut frame), black_box(&mask), color);
    });
    report("blend_image_span", n, 200, || {
        blend_image_span(black_box(&mut frame), black_box(&rgba));
    });
    report("composite_cpu_mask_full_frame", n, 100, || {
        composite_cpu(
            black_box(&mut frame),
            w,
            h,
            PixelOp::BlendMask {
                x: 0,
                y: 0,
                width: w,
                height: h,
                mask: &mask,
                color,
            },
        )
        .expect("mask");
    });
    let mut blur_buf = frame.clone();
    let mut scratch = flamewm_image_core::blur::BlurScratch::new();
    report("gaussian_blur_r8", n, 20, || {
        flamewm_image_core::blur::gaussian_blur_rgba_with(
            &mut scratch,
            black_box(&mut blur_buf),
            w,
            h,
            8.0,
        )
        .expect("blur");
    });
    report("gaussian_blur_r24_downscaled", n, 20, || {
        flamewm_image_core::blur::gaussian_blur_rgba_with(
            &mut scratch,
            black_box(&mut blur_buf),
            w,
            h,
            24.0,
        )
        .expect("blur");
    });
    let mut back = crate::soft::SoftPixels::new();
    report("backdrop_blur_cpu_node_full", n, 20, || {
        backdrop_blur_cpu(
            &mut back,
            black_box(&mut frame),
            w,
            h,
            (0, 0, w, h),
            (0, 0, w, h),
            12,
            16.0,
        )
        .expect("backdrop");
    });
    let mut fill_frame = vec![0_u8; 1920 * 1080 * 4];
    report("fill_rounded_rect_cpu_1920x1080", 1920 * 1080, 3, || {
        crate::soft::fill_rounded_rect_cpu(
            black_box(&mut fill_frame),
            1920,
            1080,
            RoundedRect {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
                radius: 12,
            },
            None,
            color,
        )
        .expect("fill");
    });
}
