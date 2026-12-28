use super::*;

fn process(pid: u32, cpu: f64) -> Process {
    Process {
        pid,
        cpu,
        ..Process::default()
    }
}

#[test]
fn every_pid_gets_a_rotating_read_within_slow_ticks() {
    for pid in [1_u32, 2, 3, 4, 5, 1_234, 99_999] {
        let due = (1..=SLOW_TICKS).filter(|tick| slow_due(pid, *tick)).count();
        assert_eq!(
            due, 1,
            "pid {pid} must be due exactly once per {SLOW_TICKS} ticks"
        );
    }
}

#[test]
fn pid_list_stays_sorted_and_unique_across_samples() {
    let mut sampler = Sampler::default();
    let _ = sampler.collect();
    let _ = sampler.collect();
    assert_ne!(sampler.pids, [] as [u32; 0]);
    assert!(
        sampler.pids.windows(2).all(|pair| pair[0] < pair[1]),
        "the walk keeps one ascending, duplicate-free pid list"
    );
}

#[test]
fn cpu_percent_scales_by_span_since_last_read() {
    // 50 process ticks over 100 global ticks on a 4-cpu box is 50% of one cpu x4 = 200%.
    assert!((cpu_percent(50, 100, 4.0) - 200.0).abs() < 1e-9);
    // Same process read after two intervals: the span doubles, so the percentage halves.
    assert!((cpu_percent(50, 200, 4.0) - 100.0).abs() < 1e-9);
    assert_eq!(
        cpu_percent(10, 0, 4.0),
        0.0,
        "zero span reports 0, never NaN"
    );
}

#[test]
fn hot_set_is_the_highest_cpu_pids_and_bounded() {
    let mut processes: Vec<Process> = (0..(HOT_COUNT as u32 + 10))
        .map(|pid| process(pid, f64::from(pid)))
        .collect();
    let mut hot = Vec::new();
    let mut ranked = Vec::new();
    hot_pids_into(&mut hot, &mut ranked, &processes);
    assert_eq!(hot.len(), HOT_COUNT);
    assert!(hot.contains(&(HOT_COUNT as u32 + 9)));
    assert!(!hot.contains(&0));
    assert!(hot.windows(2).all(|pair| pair[0] < pair[1]), "ascending");
    processes.truncate(3);
    hot_pids_into(&mut hot, &mut ranked, &processes);
    assert_eq!(hot.len(), 3);
}
