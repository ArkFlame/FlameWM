use super::*;
/// utime + stime of this process in clock ticks (`CLK_TCK` is 100 on Linux targets `FlameWM` ships for).
fn self_cpu_ticks() -> u64 {
    let text = fs::read_to_string("/proc/self/stat").unwrap_or_default();
    let fields: Vec<&str> = text
        .rsplit_once(')')
        .map(|(_, rest)| rest.split_whitespace().collect())
        .unwrap_or_default();
    match (fields.get(11), fields.get(12)) {
        (Some(u), Some(s)) => u.parse::<u64>().unwrap_or(0) + s.parse::<u64>().unwrap_or(0),
        _ => 0,
    }
}
/// cargo test -p flamewm-task-manager --release `bench_sampler` -- --ignored --nocapture
#[test]
#[ignore = "measurement only"]
fn bench_sampler_cpu_per_sample() {
    const SAMPLES: u32 = 600;
    let mut sampler = Sampler::default();
    let _ = std::hint::black_box(sampler.collect());
    let before = self_cpu_ticks();
    let started = Instant::now();
    let mut processes = 0;
    for _ in 0..SAMPLES {
        let snapshot = sampler.collect();
        processes = snapshot.processes.len();
        std::hint::black_box(&snapshot);
    }
    let wall = started.elapsed().as_secs_f64() * 1000.0 / f64::from(SAMPLES);
    let cpu = self_cpu_ticks().saturating_sub(before) as f64 * 10.0 / f64::from(SAMPLES);
    println!(
        "bench samples={SAMPLES} processes={processes} cpu_ms_per_sample={cpu:.3} wall_ms_per_sample={wall:.3}"
    );
}
