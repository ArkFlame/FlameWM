//! Ignored raster benchmark at 1280x720 and 1920x1080 (N=6, seed 42, 240 frames per mode).
//! Run: `cargo test --release -p flamewm-ribbons --test raster_bench -- --ignored --nocapture`.

use std::time::Instant;

use flamewm_ribbons::{Config, Quality, Rasterizer, Rect, Ribbons};

/// One second of 30 Hz lock-screen animation at 1080p, after a history warm-up.
/// Run with `cargo test --release -p flamewm-ribbons --test raster_bench scoped_lock_sample -- --ignored --nocapture`.
#[test]
#[ignore = "scoped performance sample; run in release mode"]
fn scoped_lock_sample() {
    use std::time::Duration;

    let (w, h) = (1920, 1080);
    let mut state = Ribbons::new_fluid_style(
        Config {
            num: 6,
            width_px: 11.0,
            span_rects: vec![Rect { x: 0, y: 0, w, h }],
            seed: 42,
        },
        0.0,
    );
    for k in 1..=540 {
        state.step_to(f64::from(k) / 60.0);
    }
    let quality = if std::env::var_os("FLAMEWM_RIBBON_BENCH_QUARTER").is_some() {
        Quality::Quarter
    } else {
        Quality::Half
    };
    let mut raster = Rasterizer::new(quality);
    let mut pixels = vec![0; (w * h * 4) as usize];
    raster.render_rgba(&state, &mut pixels);
    let (mut simulation, mut render) = (Duration::ZERO, Duration::ZERO);
    let mut frames = Vec::with_capacity(30);
    for k in 1..=30 {
        let start = Instant::now();
        state.step_to(9.0 + f64::from(k) / 30.0);
        simulation += start.elapsed();
        let start = Instant::now();
        raster.render_rgba(&state, &mut pixels);
        let elapsed = start.elapsed();
        render += elapsed;
        frames.push(elapsed);
    }
    frames.sort_unstable();
    let total = (simulation + render).as_secs_f64();
    println!(
        "1080p {quality:?}, 30 frames: simulation {:.1}%, raster {:.1}%, raster p50 {:.2} ms p95 {:.2} ms",
        100.0 * simulation.as_secs_f64() / total,
        100.0 * render.as_secs_f64() / total,
        frames[14].as_secs_f64() * 1000.0,
        frames[28].as_secs_f64() * 1000.0,
    );
}

fn bench(w: u32, h: u32, quality: Quality) {
    let config = Config {
        num: 6,
        width_px: 11.0,
        span_rects: vec![Rect { x: 0, y: 0, w, h }],
        seed: 42,
    };
    let mut r = Ribbons::new(config, 0.0);
    for k in 1..=60 * 9 {
        r.step_to(f64::from(k) / 60.0);
    }
    let mut out = vec![0u8; (w * h * 4) as usize];
    let mut rast = Rasterizer::new(quality);
    let mut times = Vec::new();
    for k in 0..240u64 {
        r.step_to((60 * 9 + 1 + k) as f64 / 60.0);
        let t0 = Instant::now();
        rast.render(&r, &mut out);
        times.push(t0.elapsed().as_secs_f64() * 1e3);
    }
    times.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let pct = |p: f64| times[((times.len() - 1) as f64 * p).round() as usize];
    println!(
        "raster_bench {quality:?} {w}x{h} N=6: p50={:.2} ms p95={:.2} ms",
        pct(0.50),
        pct(0.95)
    );
}

#[test]
#[ignore = "benchmark; run with --release --ignored --nocapture"]
fn raster_bench_1280x720_and_1920x1080() {
    for quality in [Quality::Full, Quality::Half] {
        bench(1280, 720, quality);
        bench(1920, 1080, quality);
    }
}
