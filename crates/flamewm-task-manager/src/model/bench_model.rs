//! Benchmarks of process sampling and table preparation on fixture strings: no procfs access.

use std::collections::HashMap;
use std::hint::black_box;

use super::*;
use crate::sort::{contains_folded, folded_cmp};

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}
use harness::bench;

const SCALES: [usize; 2] = [400, 5_000];

fn stat(pid: u32) -> String {
    format!(
        "{pid} (Web Content) S {ppid} 1 1 0 -1 4194304 9000 0 12 0 731 244 0 0 20 0 27 0 88123 \
         2741000000 51234 18446744073709551615 1 1 0 0 0 0 0 4096 0 0 0 0 17 3 0 0 0 0 0\n",
        ppid = pid / 3
    )
}

fn processes(count: usize) -> Vec<Process> {
    (1..=count as u32)
        .map(|pid| Process {
            pid,
            ppid: pid / 3,
            name: Arc::from(format!("Worker-{}", pid % 97)),
            command: Arc::from(format!("/usr/lib/app/Worker --id={pid} --type=renderer")),
            cpu: f64::from(pid * 7919 % 1000) / 10.0,
            ..Process::default()
        })
        .collect()
}

#[test]
#[ignore = "benchmark"]
fn bench_parse_stat() {
    for count in SCALES {
        let stats: Vec<String> = (1..=count as u32).map(stat).collect();
        let parse = |name: Option<&Arc<str>>| {
            for (i, text) in stats.iter().enumerate() {
                black_box(parse_stat_bytes(i as u32 + 1, text.as_bytes(), 4096, name));
            }
        };
        bench("tm_parse_stat", "current_new_name", count, || parse(None));
        let cached: Arc<str> = Arc::from("Web Content");
        bench("tm_parse_stat", "current_cached_name", count, || {
            parse(Some(&cached));
        });
        bench("tm_parse_stat", "split_collect", count, || {
            for text in &stats {
                let fields: Vec<&str> = text
                    .rsplit_once(')')
                    .map(|(_, rest)| rest.split_whitespace().collect())
                    .unwrap_or_default();
                let ticks: u64 = [11, 12, 19, 20, 21]
                    .iter()
                    .filter_map(|&i| fields.get(i)?.parse::<u64>().ok())
                    .sum();
                black_box(ticks);
            }
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_tree_and_hot() {
    for count in SCALES {
        let mut list = processes(count);
        bench("tm_depths", "current_binary_search", count, || {
            assign_depths(black_box(&mut list));
        });
        bench("tm_depths", "hash_parent_map", count, || {
            let parents: HashMap<u32, u32> = list.iter().map(|p| (p.pid, p.ppid)).collect();
            for p in &mut list {
                let mut depth = 0;
                let mut parent = p.ppid;
                while depth < 32 {
                    let Some(&next) = parents.get(&parent) else {
                        break;
                    };
                    if parent == p.pid || next == parent {
                        break;
                    }
                    depth += 1;
                    parent = next;
                }
                p.depth = depth;
            }
            black_box(&list);
        });
        let (mut hot, mut ranked) = (Vec::new(), Vec::new());
        bench("tm_hot_set", "current_select_nth", count, || {
            hot_pids_into(&mut hot, &mut ranked, black_box(&list));
            black_box(&hot);
        });
        bench("tm_hot_set", "full_sort", count, || {
            ranked.clear();
            ranked.extend(list.iter().map(|p| (p.cpu, p.pid)));
            ranked.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
            hot.clear();
            hot.extend(ranked.iter().take(HOT_COUNT).map(|&(_, pid)| pid));
            hot.sort_unstable();
            black_box(&hot);
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_filter_and_sort() {
    for count in SCALES {
        let list = processes(count);
        bench("tm_search", "current_fold_bytes", count, || {
            let hits = list
                .iter()
                .filter(|p| contains_folded(&p.command, "renderer"))
                .count();
            black_box(hits);
        });
        bench("tm_search", "to_lowercase", count, || {
            let hits = list
                .iter()
                .filter(|p| p.command.to_lowercase().contains("renderer"))
                .count();
            black_box(hits);
        });
        bench("tm_sort_name", "current_folded_cmp", count, || {
            let mut order: Vec<usize> = (0..list.len()).collect();
            order.sort_by(|&a, &b| folded_cmp(&list[a].name, &list[b].name));
            black_box(order);
        });
        bench("tm_sort_name", "cached_lowercase_key", count, || {
            let mut order: Vec<usize> = (0..list.len()).collect();
            order.sort_by_cached_key(|&i| list[i].name.to_lowercase());
            black_box(order);
        });
        bench("tm_sort_name", "unstable_folded_cmp", count, || {
            let mut order: Vec<usize> = (0..list.len()).collect();
            order.sort_unstable_by(|&a, &b| {
                folded_cmp(&list[a].name, &list[b].name).then(a.cmp(&b))
            });
            black_box(order);
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_system_files() {
    for cores in [8, 256] {
        let mut text = String::from("cpu  100 2 300 4000 50 6 7 8 0 0\n");
        for i in 0..cores {
            text.push_str(&format!("cpu{i} 100 2 300 4000 50 6 7 8 0 0\n"));
        }
        text.push_str("intr 12345 0 0 0\nctxt 999\n");
        let mut out = Vec::new();
        bench("tm_proc_stat", "current_reused", cores, || {
            black_box(load_cpu_into(black_box(&text), &mut out).total);
        });
        bench("tm_proc_stat", "fresh_vec", cores, || {
            black_box(load_cpu_into(black_box(&text), &mut Vec::new()).total);
        });
    }
    let meminfo: String = [
        "MemTotal",
        "MemFree",
        "MemAvailable",
        "Buffers",
        "Cached",
        "SwapCached",
        "Active",
        "Inactive",
        "SwapTotal",
        "SwapFree",
        "Dirty",
        "Writeback",
        "AnonPages",
        "Mapped",
    ]
    .iter()
    .map(|key| format!("{key}:       16318024 kB\n"))
    .collect();
    bench("tm_meminfo", "current_one_pass", 14, || {
        black_box(memory(black_box(&meminfo)));
    });
    bench("tm_meminfo", "hash_all_fields", 14, || {
        let fields: HashMap<&str, u64> = meminfo
            .lines()
            .filter_map(|line| {
                let (key, value) = line.split_once(':')?;
                Some((key, value.split_whitespace().next()?.parse().ok()?))
            })
            .collect();
        black_box(fields.get("MemAvailable").copied());
    });
    for interfaces in [3, 200] {
        let mut net = String::from("Inter-| Receive | Transmit\n face |bytes packets|bytes\n");
        for i in 0..interfaces {
            net.push_str(&format!(
                "  enp{i}s0: 123456789 1000 0 0 0 0 0 0 987654 900 0 0 0 0 0 0\n"
            ));
        }
        bench("tm_net_dev", "current", interfaces, || {
            black_box(parse_net_dev(black_box(&net)));
        });
    }
}
