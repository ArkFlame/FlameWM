// Shared micro-benchmark harness. Include from a test module and name every test `bench_*`:
//   mod harness { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../scripts/lib/bench.rs")); }
//   #[test] #[ignore = "benchmark"] fn bench_area() { harness::bench("area", "variant", 10, || { .. }); }
// Run them all with `scripts/bench-areas`. Wrap inputs and results in `std::hint::black_box`.

/// Prints `BENCH,area,variant,scale,median_ns_per_call`.
pub fn bench(area: &str, variant: &str, scale: usize, mut run: impl FnMut()) {
    const SAMPLES: usize = 15;
    const SAMPLE_NS: u128 = 200_000;
    let mut iterations = 1_u64;
    loop {
        let started = std::time::Instant::now();
        for _ in 0..iterations {
            run();
        }
        if started.elapsed().as_nanos() >= SAMPLE_NS || iterations >= 1 << 24 {
            break;
        }
        iterations *= 2;
    }
    let mut samples: Vec<f64> = (0..SAMPLES)
        .map(|_| {
            let started = std::time::Instant::now();
            for _ in 0..iterations {
                run();
            }
            started.elapsed().as_nanos() as f64 / iterations as f64
        })
        .collect();
    samples.sort_by(f64::total_cmp);
    println!("BENCH,{area},{variant},{scale},{:.1}", samples[SAMPLES / 2]);
}
