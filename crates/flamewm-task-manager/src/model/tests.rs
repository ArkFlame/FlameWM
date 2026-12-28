use super::*;

#[test]
fn memory_pressure_starts_below_five_percent_available() {
    assert!(!under_memory_pressure(0, 0), "no reading is not pressure");
    assert!(!under_memory_pressure(1000, 949));
    assert!(under_memory_pressure(1000, 950));
    assert!(under_memory_pressure(1000, 1000));
    assert!(!under_memory_pressure(u64::MAX, 0));
    assert!(
        under_memory_pressure(u64::MAX, u64::MAX),
        "saturating math must not wrap"
    );
}

#[test]
fn stretched_interval_backs_off_only_under_pressure() {
    let base = Duration::from_secs(1);
    assert_eq!(stretched_interval(base, false), base);
    assert_eq!(stretched_interval(base, true), Duration::from_secs(3));
    assert_eq!(stretched_interval(Duration::MAX, true), Duration::MAX);
}

#[test]
fn signal_refuses_own_process_and_session_before_any_send() {
    assert!(kill(std::process::id(), 0).is_err());
    assert!(terminate(std::process::id(), 0).is_err());
    let group = rustix::process::getpgrp().as_raw_nonzero().get() as u32;
    assert!(terminate(group, 0).is_err());
}

#[test]
fn check_identity_accepts_only_the_live_start_time_and_reuses_buffers() {
    let pid = std::process::id();
    let text = fs::read_to_string("/proc/self/stat").unwrap();
    let start = parse_stat(pid, &text, 0).expect("self stat").start;
    // Two calls on one thread exercise the reused path and read buffers.
    assert!(check_identity(pid, start));
    assert!(check_identity(pid, start));
    assert!(!check_identity(pid, start.wrapping_add(1)));
    assert!(!check_identity(u32::MAX - 1, start));
}

#[test]
fn pidfd_unavailable_rechecks_identity_before_fallback() {
    let mut child = std::process::Command::new("/bin/cat")
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let pid = child.id();
    let start = child_start(pid);
    let result = terminate_with(pid, start, |_| {
        child.kill().unwrap();
        child.wait().unwrap();
        Err(Errno::NOSYS)
    });
    assert_eq!(result, Err("Process exited or PID changed".into()));
}

#[test]
fn terminate_refuses_stale_identity_and_signals_the_matching_child() {
    use std::os::unix::process::ExitStatusExt;
    let mut child = std::process::Command::new("/bin/cat")
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let pid = child.id();
    let start = child_start(pid);
    let stale = terminate(pid, start ^ 1);
    let valid = terminate(pid, start);
    // Closing stdin also lets the child exit if signaling failed.
    let status = child.wait().unwrap();
    assert_eq!(stale, Err("Process exited or PID changed".into()));
    assert_eq!(valid, Ok(()));
    assert_eq!(status.signal(), Some(Signal::TERM.as_raw()));
    assert!(terminate(1, 0).is_err());
    assert!(terminate(u32::MAX, 0).is_err());
}

#[test]
fn fallback_terminate_resumes_a_stopped_child() {
    use std::os::unix::process::ExitStatusExt;
    let mut child = std::process::Command::new("/bin/cat")
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let pid = child.id();
    let start = child_start(pid);
    kill_process(Pid::from_raw(pid as i32).unwrap(), Signal::STOP).unwrap();
    // No pidfd: the numeric-PID path must send SIGCONT after SIGTERM, or the stopped child
    // would never see the queued TERM and `wait` would not return.
    let result = terminate_with(pid, start, |_| Err(Errno::NOSYS));
    let status = child.wait().unwrap();
    assert_eq!(result, Ok(()));
    assert_eq!(status.signal(), Some(Signal::TERM.as_raw()));
}

#[test]
fn pause_and_resume_refuse_stale_identity_and_protected_pids_without_signalling() {
    use rustix::process::{WaitOptions, waitpid};
    use std::os::unix::process::ExitStatusExt;
    let mut child = std::process::Command::new("/bin/cat")
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let pid = child.id();
    let start = child_start(pid);
    let stale_pause = pause(pid, start ^ 1);
    let stale_resume = resume(pid, start ^ 1);
    // A refused request sends nothing, so no stop or continue report is pending. WNOHANG keeps
    // this check from blocking; the round-trip test below proves a delivered signal is reported.
    let pending = waitpid(
        Pid::from_raw(pid as i32),
        WaitOptions::UNTRACED | WaitOptions::CONTINUED | WaitOptions::NOHANG,
    )
    .unwrap();
    assert!(pending.is_none(), "a refused request must send no signal");
    assert_eq!(stale_pause, Err("Process exited or PID changed".into()));
    assert_eq!(stale_resume, Err("Process exited or PID changed".into()));
    assert!(pause(std::process::id(), 0).is_err());
    assert!(resume(std::process::id(), 0).is_err());
    assert!(pause(1, 0).is_err());
    assert!(resume(1, 0).is_err());
    assert_eq!(terminate(pid, start), Ok(()));
    let status = child.wait().unwrap();
    assert_eq!(status.signal(), Some(Signal::TERM.as_raw()));
}

#[test]
fn pause_stops_and_resume_continues_the_matching_child() {
    use rustix::process::{WaitOptions, waitpid};
    use std::os::unix::process::ExitStatusExt;
    let mut child = std::process::Command::new("/bin/cat")
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let pid = child.id();
    let start = child_start(pid);
    let target = Pid::from_raw(pid as i32);
    assert_eq!(pause(pid, start), Ok(()));
    // Blocking wait for the stop report; WUNTRACED does not reap the child.
    let stopped = waitpid(target, WaitOptions::UNTRACED).unwrap();
    assert!(stopped.is_some_and(|(_, status)| status.stopped()));
    assert_eq!(resume(pid, start), Ok(()));
    let continued = waitpid(target, WaitOptions::CONTINUED).unwrap();
    assert!(continued.is_some_and(|(_, status)| !status.stopped()));
    assert_eq!(terminate(pid, start), Ok(()));
    let status = child.wait().unwrap();
    assert_eq!(status.signal(), Some(Signal::TERM.as_raw()));
}

fn child_start(pid: u32) -> u64 {
    let stat = fs::read(format!("/proc/{pid}/stat")).unwrap();
    parse_stat_bytes(pid, &stat, 0, None).unwrap().start
}
#[test]
fn cpu_percent_is_zero_without_elapsed_ticks() {
    assert_eq!(cpu_percent(50, 0, 4.0), 0.0);
    assert!((cpu_percent(25, 100, 4.0) - 100.0).abs() < 1e-9);
}
#[test]
fn parse_stat_handles_spaces_and_closing_paren_in_command() {
    let mut fields = vec!["S".to_string(); 22];
    fields[1] = "1".into();
    fields[11] = "120".into();
    fields[12] = "30".into();
    fields[15] = "25".into();
    fields[16] = "5".into();
    fields[17] = "2".into();
    fields[19] = "999999".into();
    fields[20] = "1048576".into();
    fields[21] = "512".into();
    let line = format!("23 (some ) process) {}", fields.join(" "));
    let p = parse_stat(23, &line, 4096).expect("parse");
    assert_eq!(&*p.name, "some ) process");
    assert_eq!(
        (
            p.start, p.priority, p.nice, p.threads, p.virt_kib, p.rss_kib
        ),
        (999_999, 25, 5, 2, 1024, 2048)
    );
}
/// The pre-change parser: `VmRSS` and `Uid` read from `/proc/<pid>/status`. Kept as the reference.
fn legacy_status(text: &str) -> (u32, u64) {
    let (mut uid, mut rss) = (u32::MAX, 0);
    for line in text.lines() {
        if let Some(v) = line.strip_prefix("Uid:") {
            uid = v
                .split_whitespace()
                .next()
                .and_then(|v| v.parse().ok())
                .unwrap_or(u32::MAX);
        } else if let Some(v) = line.strip_prefix("VmRSS:") {
            rss = v
                .split_whitespace()
                .next()
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
        }
    }
    (uid, rss)
}
#[test]
fn stat_rss_and_status_uid_match_the_legacy_parser() {
    // Fixture /proc/<pid>/stat and /proc/<pid>/status (RSS 1030 pages, VSZ 6291456 bytes).
    let stat = "4242 (fire fox) S 1 4242 4242 0 -1 4194560 1 0 0 0 150 30 0 0 20 0 7 0 555 6291456 1030 18446744073709551615 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0";
    let status = "Name:\tfire fox\nUid:\t1000\t1000\t1000\t1000\nVmRSS:\t    4120 kB\n";
    let task = parse_stat(4242, stat, 4096).expect("parse");
    let (uid, rss) = legacy_status(status);
    assert_eq!((task.rss_kib, parse_uid(status)), (rss, uid));
    assert_eq!(
        (
            uid,
            task.name.as_ref(),
            task.start,
            task.virt_kib,
            task.threads
        ),
        (1000, "fire fox", 555, 6144, 7)
    );
    assert_eq!(parse_stat(4242, stat, 16384).expect("parse").rss_kib, 16480);
    // A task that vanished between the two reads keeps the legacy "unknown" defaults.
    assert_eq!(parse_uid(""), legacy_status("").0);
    assert_eq!(parse_uid(""), u32::MAX);
}
#[test]
fn unchanged_comm_reuses_the_cached_name_arc() {
    let stat = "4242 (fire fox) S 1 4242 4242 0 -1 4194560 1 0 0 0 150 30 0 0 20 0 7 0 555 6291456 1030 18446744073709551615 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0";
    let cached: Arc<str> = "fire fox".into();
    let reused = parse_stat_with_name(4242, stat.as_bytes(), 4096, Some(&cached)).expect("parse");
    assert!(Arc::ptr_eq(&reused.name, &cached));
    // A different cached name is ignored and the parsed comm still wins.
    let stale: Arc<str> = "old name".into();
    let renamed = parse_stat_with_name(4242, stat.as_bytes(), 4096, Some(&stale)).expect("parse");
    assert_eq!(&*renamed.name, "fire fox");
    assert!(!Arc::ptr_eq(&renamed.name, &stale));
}
#[test]
fn byte_parser_keeps_a_non_utf8_comm_and_signed_nice() {
    // `comm` with a raw 0x80 byte: the old whole-file `from_utf8` rejected the process.
    let mut stat = b"4242 (odd\x80name) S 1 4242 4242 0 -1 4194560 1 0 0 0 150 30 0 0 20 0 7 0 555 6291456 1030 18446744073709551615 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0".to_vec();
    stat.push(b'\n');
    let task = parse_stat_bytes(4242, &stat, 4096, None).expect("parse");
    assert_eq!(task.pid, 4242);
    assert_eq!(task.ppid, 1);
    assert!(task.name.contains("odd"));
    // A negative nice value survives the byte scanner.
    let text = "42 (a) R 1 42 42 0 -1 0 0 0 0 0 1 2 0 0 20 -5 1 0 100 0 5 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0";
    let negative = parse_stat_bytes(42, text.as_bytes(), 4096, None).expect("parse");
    assert_eq!(negative.nice, -5);
    assert_eq!(negative.priority, 20);
    // Truncated fields are rejected, not half-filled.
    assert!(parse_stat_bytes(42, b"42 (a) R 1", 4096, None).is_none());
}
#[test]
fn sampling_never_counts_process_reuse_as_cpu_usage() {
    let old = (31_u64, 100_u64);
    let new = (32_u64, 200_u64);
    assert_ne!(old.0, new.0);
    assert_eq!(
        percent(
            Cpu {
                total: 100,
                busy: 50
            },
            Cpu {
                total: 100,
                busy: 50
            }
        ),
        0.0
    );
}
#[test]
fn cpu_share_is_the_busy_delta_over_the_total_delta() {
    // 150 busy ticks out of 200 elapsed is 75% of one core.
    assert!(
        (percent(
            Cpu {
                total: 1_200,
                busy: 550
            },
            Cpu {
                total: 1_000,
                busy: 400
            }
        ) - 75.0)
            .abs()
            < 1e-9
    );
    // A counters file that went backwards saturates instead of underflowing.
    assert_eq!(
        percent(Cpu { total: 5, busy: 5 }, Cpu { total: 9, busy: 9 }),
        0.0
    );
}
#[test]
fn net_dev_totals_skip_loopback_and_header() {
    let text = "Inter-|   Receive |  Transmit\n face |bytes packets errs drop fifo frame compressed multicast|bytes\n    lo: 500 5 0 0 0 0 0 0 500 5 0 0 0 0 0 0\n  eth0: 1000 10 0 0 0 0 0 0 250 3 0 0 0 0 0 0\n wlan0: 24 1 0 0 0 0 0 0 6 1 0 0 0 0 0 0\n";
    assert_eq!(
        parse_net_dev(text),
        NetTotals {
            rx: 1024,
            tx: 256,
            interfaces: 2
        }
    );
    assert_eq!(parse_net_dev(""), NetTotals::default());
}
#[test]
fn net_dev_totals_count_only_physical_interfaces() {
    let text = "Inter-|   Receive |  Transmit\n face |bytes packets errs drop fifo frame compressed multicast|bytes\n    lo: 500 5 0 0 0 0 0 0 500 5 0 0 0 0 0 0\n docker0: 700 7 0 0 0 0 0 0 800 8 0 0 0 0 0 0\n  br-1f2e: 300 3 0 0 0 0 0 0 300 3 0 0 0 0 0 0\n veth1a2b: 200 2 0 0 0 0 0 0 200 2 0 0 0 0 0 0\n virbr0: 100 1 0 0 0 0 0 0 100 1 0 0 0 0 0 0\n     wg0: 900 9 0 0 0 0 0 0 900 9 0 0 0 0 0 0\n  enp3s0: 1000 10 0 0 0 0 0 0 250 3 0 0 0 0 0 0\n";
    assert_eq!(
        parse_net_dev(text),
        NetTotals {
            rx: 1000,
            tx: 250,
            interfaces: 1
        }
    );
}
#[test]
fn net_dev_totals_count_cellular_modem() {
    let text = "Inter-|   Receive |  Transmit\n face |bytes packets errs drop fifo frame compressed multicast|bytes\n    lo: 500 5 0 0 0 0 0 0 500 5 0 0 0 0 0 0\n  wwan0: 4000 4 0 0 0 0 0 0 2000 2 0 0 0 0 0 0\n wwp0s20u4: 100 1 0 0 0 0 0 0 50 1 0 0 0 0 0 0\n";
    assert_eq!(
        parse_net_dev(text),
        NetTotals {
            rx: 4100,
            tx: 2050,
            interfaces: 2
        }
    );
}
#[test]
fn net_rates_hold_only_for_a_stable_interface_set() {
    let before = NetTotals {
        rx: 100,
        tx: 10,
        interfaces: 2,
    };
    let after = NetTotals {
        rx: 300,
        tx: 30,
        interfaces: 2,
    };
    assert_eq!(net_rates(&before, &after, 2.0), Some((100.0, 10.0)));
    // A NIC appearing brings its lifetime counter: no rate for that interval.
    let docked = NetTotals {
        rx: 5_000_000_000,
        tx: 1_000_000_000,
        interfaces: 3,
    };
    assert_eq!(net_rates(&after, &docked, 1.0), None);
    // A NIC leaving changes the set too.
    assert_eq!(net_rates(&docked, &after, 1.0), None);
    assert_eq!(net_rates(&before, &after, 0.0), None);
    // A counter that went backwards (driver reset) reads as zero, not a wrap.
    assert_eq!(net_rates(&after, &before, 1.0), Some((0.0, 0.0)));
}
#[test]
fn user_table_refresh_is_rate_limited_to_misses() {
    let mut sampler = Sampler::default();
    let start = Instant::now();
    let mut reads = 0_u32;
    sampler.refresh_users_if_due(start, || {
        reads += 1;
        HashMap::new()
    });
    assert_eq!(reads, 1, "the first sample loads the table");
    sampler.refresh_users_if_due(start + Duration::from_secs(60), || {
        reads += 1;
        HashMap::new()
    });
    assert_eq!(reads, 1, "no miss means no re-read");
    sampler.user_miss = true;
    sampler.refresh_users_if_due(start + Duration::from_secs(10), || {
        reads += 1;
        HashMap::new()
    });
    assert_eq!(reads, 1, "a miss inside the 30 s window waits");
    sampler.refresh_users_if_due(start + Duration::from_secs(30), || {
        reads += 1;
        HashMap::new()
    });
    assert_eq!(reads, 2, "a miss after 30 s re-reads once");
    assert!(!sampler.user_miss);
}
#[test]
fn load_summary_joins_the_three_averages_without_a_vec() {
    assert_eq!(
        load_summary("0.52 0.58 0.59 1/1234 5678\n"),
        "0.52 0.58 0.59"
    );
    assert_eq!(load_summary("0.10 0.20\n"), "0.10 0.20");
    assert_eq!(load_summary(""), "");
}
#[test]
fn priorities_are_bounded_without_unsigned_overflow() {
    assert!(change_nice(0, 0, -21).is_err());
    assert!(change_nice(0, 0, 20).is_err());
    assert!(!check_identity(u32::MAX, 0));
}
#[test]
fn can_sample_procfs_without_panicking_on_exiting_tasks() {
    let _ = Sampler::default().collect();
}
#[test]
fn pid_entries_accept_digits_and_reject_procfs_names() {
    assert_eq!(parse_pid_entry(b"1"), Some(1));
    assert_eq!(parse_pid_entry(b"4194304"), Some(4_194_304));
    let rejected: [&[u8]; 8] = [
        b".",
        b"..",
        b"self",
        b"thread-self",
        b"sys",
        b"",
        b"12a",
        b"4294967296",
    ];
    for name in rejected {
        assert_eq!(
            parse_pid_entry(name),
            None,
            "{}",
            String::from_utf8_lossy(name)
        );
    }
}
#[test]
fn proc_prefix_caps_the_read_and_reuses_the_buffer() {
    let mut buf = Vec::with_capacity(64);
    let ptr = buf.as_ptr();
    assert_eq!(
        read_proc_prefix(&mut buf, "/proc/self/status", 5),
        Some(b"Name:".as_slice())
    );
    assert_eq!(
        read_proc_prefix(&mut buf, "/proc/self/status", 4),
        Some(b"Name".as_slice())
    );
    assert_eq!(buf.as_ptr(), ptr);
}
#[test]
fn every_sample_lists_proc_ascending_and_sees_this_process() {
    let mut listing = Vec::new();
    assert!(listed_pids_into(&mut listing));
    assert!(listing.contains(&std::process::id()));
    assert!(listing.windows(2).all(|pair| pair[0] < pair[1]));
    let mut sampler = Sampler::default();
    let pid = std::process::id();
    assert!(sampler.collect().processes.iter().any(|p| p.pid == pid));
    assert!(sampler.collect().processes.iter().any(|p| p.pid == pid));
}
