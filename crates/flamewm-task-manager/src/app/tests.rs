use crate::sort::{contains_folded, pid_contains};
use crate::ui_state::{display_name, memory_text_into};

use super::*;
#[test]
fn name_sort_is_case_insensitive_with_pid_tiebreak() {
    let proc = |pid: u32, name: &str| {
        let mut p = model::Process::default();
        p.pid = pid;
        p.name = name.into();
        p
    };
    let (actions, _rx) = std::sync::mpsc::sync_channel(1);
    let mut app = Application::new(SettingsSnapshot::new(0), actions);
    app.snapshot.processes = vec![
        proc(3, "bash"),
        proc(1, "Zed"),
        proc(2, "apple"),
        proc(4, "Apple"),
    ];
    app.sort = Sort::Name;
    app.descending = false;
    app.ensure_hits();
    let names: Vec<u32> = app
        .hits
        .iter()
        .map(|&i| app.snapshot.processes[i].pid)
        .collect();
    assert_eq!(names, vec![2, 4, 3, 1]);
}
#[test]
fn name_order_folds_case_without_per_process_strings() {
    use std::cmp::Ordering;
    assert_eq!(folded_cmp("apple", "Apple"), Ordering::Equal);
    assert_eq!(folded_cmp("apple", "Zed"), Ordering::Less);
    assert_eq!(folded_cmp("Zed", "apple"), Ordering::Greater);
    assert_eq!(folded_cmp("", "a"), Ordering::Less);
    // Non-ASCII pairs keep the former `to_lowercase()` comparison.
    assert_eq!(folded_cmp("Äpfel", "äpfel"), Ordering::Equal);
    assert_eq!(folded_cmp("Zé", "zz"), Ordering::Greater);
    // Final sigma: `to_lowercase` maps word-final Σ to ς, so the fallback must match it.
    assert_eq!(folded_cmp("ΑΣ", "ας"), Ordering::Equal);
}
#[test]
fn row_text_cache_rebuilds_only_changed_cells() {
    let mut process = model::Process::default();
    process.pid = 42;
    process.start = 7;
    process.name = "worker".into();
    process.command = "/usr/bin/worker".into();
    process.threads = 3;
    process.virt_kib = 2048;
    process.cpu = 12.34;
    let mut row = RowText::default();
    row.update(&process);
    assert_eq!(row.name_text, "worker");
    assert_eq!(row.pid_text, "42");
    assert_eq!(row.threads_text, "3");
    assert_eq!(row.virt_text, "2.0 MB");
    assert_eq!(row.cpu_text, "12.3%");
    let cpu_text = row.cpu_text.clone();
    // A new name rebuilds the name cell only; the CPU cell is reused as-is.
    process.name = "worker2".into();
    row.update(&process);
    assert_eq!(row.name_text, "worker2");
    assert_eq!(row.cpu_text, cpu_text);
    process.cpu = 50.0;
    row.update(&process);
    assert_eq!(row.cpu_text, "50.0%");
    // A different process identity (PID plus start time) rebuilds the row.
    process.pid = 43;
    process.name = "other".into();
    row.update(&process);
    assert_eq!(row.pid_text, "43");
    assert_eq!(row.name_text, "other");
}
#[test]
fn ordering_is_cached_until_the_snapshot_or_sort_invalidates_it() {
    let proc = |pid: u32| {
        let mut p = model::Process::default();
        p.pid = pid;
        p
    };
    let (actions, _rx) = std::sync::mpsc::sync_channel(1);
    let mut app = Application::new(SettingsSnapshot::new(0), actions);
    app.snapshot.processes = vec![proc(2), proc(1)];
    app.sort = Sort::Pid;
    app.descending = false;
    app.ensure_hits();
    let cached = app.hits.clone();
    // Reordering the backing table without invalidating reuses the previous order.
    app.snapshot.processes.reverse();
    app.ensure_hits();
    assert_eq!(app.hits, cached);
    // A new sample invalidates the cache and the order follows the new table.
    app.hits_dirty = true;
    app.ensure_hits();
    let pids: Vec<u32> = app
        .hits
        .iter()
        .map(|&i| app.snapshot.processes[i].pid)
        .collect();
    assert_eq!(pids, vec![1, 2]);
}
#[test]
fn memory_progress_is_bounded_in_all_cases() {
    assert_eq!(fraction_width(200, 100, 240), 240.0);
    assert_eq!(fraction_width(0, 0, 240), 0.0);
    assert_eq!(fraction_width(50, 100, 240), 120.0);
}
#[test]
fn default_accent_and_surface_match_flamewm_settings() {
    let snap = SettingsSnapshot::new(0);
    assert_eq!(accent_color(&snap), 0x00d3_2f2f);
    // Translucent default: the surface is 75% alpha.
    assert_eq!(surface_fill(&snap).alpha, 191);
}
#[test]
fn load_colors_run_from_teal_through_amber_to_red() {
    assert_eq!(load_color(0.0), 0x003d_dbd9);
    assert_eq!(load_color(60.0), 0x00f4_c152);
    assert_eq!(load_color(100.0), 0x00ff_6b6b);
    assert_eq!(load_color(250.0), 0x00ff_6b6b);
    assert_eq!(heat_alpha(-1.0), 14);
    assert_eq!(heat_alpha(9.0), 130);
}
#[test]
fn core_tracks_share_the_processor_card() {
    let one = core_track_width(WIDTH as f32, 1);
    let two = core_track_width(WIDTH as f32, 2);
    assert!(one > 2.0 * two);
    assert_eq!(core_track_width(100.0, 4), 0.0);
}
#[test]
fn display_name_restores_names_cut_by_the_kernel() {
    let mut process = model::Process::default();
    process.name = "flamewm-task-ma".into();
    process.command = "/usr/bin/flamewm-task-manager --flag".into();
    assert_eq!(display_name(&process), "flamewm-task-manager");
    process.command = "python3 script.py".into();
    assert_eq!(display_name(&process), "flamewm-task-ma");
    process.name = "bash".into();
    assert_eq!(display_name(&process), "bash");
}
#[test]
fn rates_and_memory_use_readable_units() {
    let rate = |bytes| {
        let mut text = String::new();
        rate_into(&mut text, bytes);
        text
    };
    assert_eq!(rate(512.0), "512 B/s");
    assert_eq!(rate(2048.0), "2.0 KiB/s");
    assert_eq!(rate(3.0 * 1_048_576.0), "3.0 MiB/s");
    let memory = |kib| {
        let mut text = String::new();
        memory_text_into(&mut text, kib);
        text
    };
    assert_eq!(memory(2048), "2.0 MB");
    assert_eq!(memory(3 * 1024 * 1024), "3.00 GB");
}
#[test]
fn default_rows_fit_without_clipping_and_resize_is_bounded() {
    assert_eq!(visible_rows(HEIGHT), 15);
    assert_eq!(visible_rows(0), 1);
    // 4096px fits 125 rows after the fixed chrome; the `ROWS` cap binds once the
    // viewport reaches the full 256-slot ceiling.
    assert_eq!(visible_rows(4096), 125);
    assert_eq!(visible_rows(FIXED_HEIGHT + MAX_VIEWPORT_HEIGHT), ROWS);
}
#[test]
fn only_visible_slots_are_formatted() {
    // Default window shows 15 of 500 rows; scroll to the end leaves only the tail.
    assert_eq!(visible_slots(0, 15, 500), 0..15);
    assert_eq!(visible_slots(490, 15, 500), 0..10);
    // A table shorter than the window and an empty table format nothing extra.
    assert_eq!(visible_slots(0, 15, 3), 0..3);
    assert_eq!(visible_slots(0, 15, 0), 0..0);
    // Never more slots than the fixed row buffers hold.
    assert_eq!(visible_slots(0, ROWS + 5, 1000), 0..ROWS);
}
#[test]
fn search_folds_ascii_case_and_matches_pid_digits_in_place() {
    assert!(contains_folded("Firefox", "fire"));
    assert!(contains_folded("firefox", "FIRE"));
    assert!(!contains_folded("firefox", "chrome"));
    assert!(!contains_folded("fire", "firefox"));
    assert!(pid_contains(4242, "242"));
    assert!(pid_contains(0, "0"));
    assert!(!pid_contains(4242, "999"));
}
#[test]
fn hidden_sampler_never_arms_the_channel_timer() {
    let source = include_str!("../lib.rs");
    let production = source
        .split("\n#[cfg(test)]")
        .next()
        .expect("task-manager production source");
    let wait = production
        .split("// Sleep on the worker channel until the next sample is due")
        .nth(1)
        .expect("sampler channel wait");
    let before_wait = wait
        .split("match action_rx.recv_timeout(remaining)")
        .next()
        .expect("worker channel wait");
    assert!(
        before_wait.contains("worker_hidden.load"),
        "visibility must be re-checked before arming the 1 s channel timer"
    );
    assert!(
        !wait.contains("std::thread::sleep"),
        "disconnect must not arm a final timed sleep"
    );
}
#[test]
fn worker_checks_visibility_before_collecting() {
    let source = include_str!("../lib.rs");
    let production = source
        .split("\n#[cfg(test)]")
        .next()
        .expect("task-manager production source");
    let collect = production
        .find("sampler.collect_gated(")
        .expect("worker sampler collect");
    let gate = production[..collect]
        .rfind("worker_gate.wait_visible")
        .expect("worker must wait for visibility before collecting");
    assert!(production[gate..collect].contains("if worker_hidden.load(Ordering::Relaxed)"));
}
#[test]
fn hidden_flag_is_rechecked_after_the_sample_walk() {
    // A hide that lands during a walk must drop the snapshot, never send it to the UI.
    let source = include_str!("../lib.rs");
    let production = source
        .split("\n#[cfg(test)]")
        .next()
        .expect("task-manager production source");
    let collect = production
        .find("sampler.collect_gated(")
        .expect("worker sampler collect");
    let send = production[collect..]
        .find("send_snapshot_latest(&sender")
        .map(|offset| offset + collect)
        .expect("worker snapshot send");
    let recheck = production[collect..send]
        .find("worker_hidden.load(Ordering::Relaxed)")
        .map(|offset| offset + collect);
    assert!(
        recheck.is_some(),
        "a hide during the walk must be re-read before the snapshot is sent"
    );
}
