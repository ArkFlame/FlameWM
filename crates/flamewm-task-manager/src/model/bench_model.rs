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

/// The first 22 fields after the command name.
type Fields<'a> = [&'a [u8]; 22];
type Tokenize = for<'a> fn(&'a [u8]) -> Option<Fields<'a>>;

fn take<'a>(mut fields: impl Iterator<Item = &'a [u8]>) -> Option<Fields<'a>> {
    let mut out: Fields<'a> = [b""; 22];
    for slot in &mut out {
        *slot = fields.next()?;
    }
    Some(out)
}

fn tok_slice_split(rest: &[u8]) -> Option<Fields<'_>> {
    take(
        rest.split(u8::is_ascii_whitespace)
            .filter(|field| !field.is_empty()),
    )
}

fn tok_str_ascii(rest: &[u8]) -> Option<Fields<'_>> {
    let text = std::str::from_utf8(rest).ok()?;
    take(text.split_ascii_whitespace().map(str::as_bytes))
}

fn tok_str_unicode(rest: &[u8]) -> Option<Fields<'_>> {
    let text = std::str::from_utf8(rest).ok()?;
    take(text.split_whitespace().map(str::as_bytes))
}

fn tok_collect(rest: &[u8]) -> Option<Fields<'_>> {
    let all: Vec<&[u8]> = rest
        .split(u8::is_ascii_whitespace)
        .filter(|field| !field.is_empty())
        .collect();
    all.get(..22)?.try_into().ok()
}

fn tok_chunk_by(rest: &[u8]) -> Option<Fields<'_>> {
    take(
        rest.chunk_by(|a, b| a.is_ascii_whitespace() == b.is_ascii_whitespace())
            .filter(|run| !run[0].is_ascii_whitespace()),
    )
}

fn tok_single_space(rest: &[u8]) -> Option<Fields<'_>> {
    take(rest.trim_ascii().split(|&byte| byte == b' '))
}

fn tok_splitn(rest: &[u8]) -> Option<Fields<'_>> {
    take(rest.trim_ascii().splitn(23, |&byte| byte == b' '))
}

fn tok_from_fn(mut rest: &[u8]) -> Option<Fields<'_>> {
    take(std::iter::from_fn(move || {
        rest = rest.trim_ascii_start();
        if rest.is_empty() {
            return None;
        }
        let end = rest
            .iter()
            .position(u8::is_ascii_whitespace)
            .unwrap_or(rest.len());
        let (field, tail) = rest.split_at(end);
        rest = tail;
        Some(field)
    }))
}

fn tok_separator_positions(rest: &[u8]) -> Option<Fields<'_>> {
    let mut start = 0;
    let separators = rest
        .iter()
        .enumerate()
        .filter(|(_, byte)| byte.is_ascii_whitespace())
        .map(|(at, _)| at)
        .chain(std::iter::once(rest.len()));
    take(separators.filter_map(move |end| {
        let field = &rest[start..end];
        start = end + 1;
        (!field.is_empty()).then_some(field)
    }))
}

fn tok_boundaries(rest: &[u8]) -> Option<Fields<'_>> {
    let mut out: Fields<'_> = [b""; 22];
    let mut count = 0;
    let mut begin = None;
    for (at, byte) in rest.iter().chain(b" ").enumerate() {
        match (byte.is_ascii_whitespace(), begin) {
            (false, None) => begin = Some(at),
            (true, Some(from)) => {
                out[count] = &rest[from..at];
                count += 1;
                if count == 22 {
                    return Some(out);
                }
                begin = None;
            }
            _ => {}
        }
    }
    None
}

const TOKENIZERS: [(&str, Tokenize); 10] = [
    ("slice_split", tok_slice_split),
    ("str_split_ascii", tok_str_ascii),
    ("str_split_unicode", tok_str_unicode),
    ("collect_vec", tok_collect),
    ("chunk_by", tok_chunk_by),
    ("single_space", tok_single_space),
    ("splitn", tok_splitn),
    ("from_fn", tok_from_fn),
    ("separator_positions", tok_separator_positions),
    ("state_machine", tok_boundaries),
];

fn number<T: std::str::FromStr>(field: &[u8]) -> Option<T> {
    std::str::from_utf8(field).ok()?.parse().ok()
}

fn parse_with(
    pid: u32,
    text: &[u8],
    cached: Option<&Arc<str>>,
    tokenize: Tokenize,
) -> Option<Process> {
    let first = text.iter().position(|&byte| byte == b'(')?;
    let last = text.iter().rposition(|&byte| byte == b')')?;
    if first >= last || number::<u32>(text.get(..first)?.trim_ascii())? != pid {
        return None;
    }
    let fields = tokenize(text.get(last + 1..)?)?;
    let comm = text.get(first + 1..last)?;
    let name = match cached {
        Some(existing) if existing.as_bytes() == comm => Arc::clone(existing),
        _ => Arc::from(sanitize(&String::from_utf8_lossy(comm), 64)),
    };
    Some(Process {
        pid,
        ppid: number(fields[1])?,
        name,
        state: char::from(*fields[0].first()?),
        priority: number(fields[15])?,
        nice: number(fields[16])?,
        threads: number(fields[17])?,
        start: number(fields[19])?,
        virt_kib: number::<u64>(fields[20])? / 1024,
        rss_kib: number::<u64>(fields[21])?.saturating_mul(4096) / 1024,
        ticks: number::<u64>(fields[11])?.saturating_add(number(fields[12])?),
        ..Process::default()
    })
}

#[test]
#[ignore = "benchmark"]
fn bench_parse_stat() {
    for count in SCALES {
        let stats: Vec<String> = (1..=count as u32).map(stat).collect();
        for (i, text) in stats.iter().enumerate() {
            let pid = i as u32 + 1;
            let current = format!("{:?}", parse_stat_bytes(pid, text.as_bytes(), 4096, None));
            assert!(current.starts_with("Some"));
            for (name, tokenize) in TOKENIZERS {
                let got = parse_with(pid, text.as_bytes(), None, tokenize);
                assert_eq!(format!("{got:?}"), current, "{name}");
            }
        }
        let parse = |name: Option<&Arc<str>>| {
            for (i, text) in stats.iter().enumerate() {
                black_box(parse_stat_bytes(i as u32 + 1, text.as_bytes(), 4096, name));
            }
        };
        bench("tm_parse_stat", "current", count, || parse(None));
        let cached: Arc<str> = Arc::from("Web Content");
        bench("tm_parse_stat", "current_cached_name", count, || {
            parse(Some(&cached));
        });
        for (name, tokenize) in TOKENIZERS {
            bench("tm_parse_stat", name, count, || {
                for (i, text) in stats.iter().enumerate() {
                    black_box(parse_with(i as u32 + 1, text.as_bytes(), None, tokenize));
                }
            });
        }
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

const NEEDLE: &str = "renderer";

fn count_commands(list: &[Process], mut matches: impl FnMut(&[u8]) -> bool) -> usize {
    list.iter()
        .filter(|p| matches(p.command.as_bytes()))
        .count()
}

fn search_windows(list: &[Process]) -> usize {
    count_commands(list, |hay| {
        hay.windows(NEEDLE.len())
            .any(|w| w.eq_ignore_ascii_case(NEEDLE.as_bytes()))
    })
}

fn search_ascii_lower(list: &[Process]) -> usize {
    list.iter()
        .filter(|p| p.command.to_ascii_lowercase().contains(NEEDLE))
        .count()
}

fn search_reused_buffer(list: &[Process]) -> usize {
    let mut buffer = String::new();
    list.iter()
        .filter(|p| {
            buffer.clear();
            buffer.push_str(&p.command);
            buffer.make_ascii_lowercase();
            buffer.contains(NEEDLE)
        })
        .count()
}

fn search_first_byte(list: &[Process]) -> usize {
    let needle = NEEDLE.as_bytes();
    count_commands(list, |hay| {
        hay.iter().enumerate().any(|(at, byte)| {
            byte.eq_ignore_ascii_case(&needle[0])
                && hay
                    .get(at..at + needle.len())
                    .is_some_and(|w| w.eq_ignore_ascii_case(needle))
        })
    })
}

fn search_horspool(list: &[Process]) -> usize {
    let needle = NEEDLE.as_bytes();
    let mut shift = [needle.len(); 256];
    for (at, &byte) in needle[..needle.len() - 1].iter().enumerate() {
        shift[usize::from(byte)] = needle.len() - 1 - at;
    }
    count_commands(list, |hay| {
        let mut start = 0;
        while let Some(window) = hay.get(start..start + needle.len()) {
            if window.eq_ignore_ascii_case(needle) {
                return true;
            }
            start += shift[usize::from(window[needle.len() - 1].to_ascii_lowercase())];
        }
        false
    })
}

fn search_kmp(list: &[Process]) -> usize {
    let needle = NEEDLE.as_bytes();
    let mut failure = [0_usize; NEEDLE.len()];
    let mut len = 0;
    for at in 1..needle.len() {
        while len > 0 && needle[at] != needle[len] {
            len = failure[len - 1];
        }
        if needle[at] == needle[len] {
            len += 1;
        }
        failure[at] = len;
    }
    count_commands(list, |hay| {
        let mut matched = 0;
        for byte in hay {
            let byte = byte.to_ascii_lowercase();
            while matched > 0 && byte != needle[matched] {
                matched = failure[matched - 1];
            }
            if byte == needle[matched] {
                matched += 1;
                if matched == needle.len() {
                    return true;
                }
            }
        }
        false
    })
}

fn search_bitap(list: &[Process]) -> usize {
    let mut masks = [0_u64; 256];
    for (at, &byte) in NEEDLE.as_bytes().iter().enumerate() {
        masks[usize::from(byte)] |= 1 << at;
        masks[usize::from(byte.to_ascii_uppercase())] |= 1 << at;
    }
    let done = 1_u64 << (NEEDLE.len() - 1);
    count_commands(list, |hay| {
        let mut state = 0_u64;
        hay.iter().any(|&byte| {
            state = ((state << 1) | 1) & masks[usize::from(byte)];
            state & done != 0
        })
    })
}

/// The needle is eight ASCII letters, so it fits one word and `| 0x20` folds case exactly.
fn search_rolling_word(list: &[Process]) -> usize {
    let target = NEEDLE
        .bytes()
        .fold(0_u64, |word, byte| (word << 8) | u64::from(byte));
    count_commands(list, |hay| {
        let mut word = 0_u64;
        hay.iter().any(|&byte| {
            word = (word << 8) | u64::from(byte | 0x20);
            word == target
        })
    })
}

type Search = fn(&[Process]) -> usize;

fn identity(list: &[Process]) -> Vec<usize> {
    (0..list.len()).collect()
}

fn lower_names(list: &[Process]) -> Vec<String> {
    list.iter().map(|p| p.name.to_ascii_lowercase()).collect()
}

fn sort_precomputed_keys(list: &[Process]) -> Vec<usize> {
    let keys = lower_names(list);
    let mut order = identity(list);
    order.sort_by(|&a, &b| keys[a].cmp(&keys[b]));
    order
}

fn sort_key_pairs(list: &[Process]) -> Vec<usize> {
    let mut pairs: Vec<(String, usize)> = lower_names(list).into_iter().zip(0..).collect();
    pairs.sort_unstable();
    pairs.into_iter().map(|(_, at)| at).collect()
}

fn sort_btree_set(list: &[Process]) -> Vec<usize> {
    let set: std::collections::BTreeSet<(String, usize)> =
        lower_names(list).into_iter().zip(0..).collect();
    set.into_iter().map(|(_, at)| at).collect()
}

fn sort_binary_heap(list: &[Process]) -> Vec<usize> {
    let mut heap: std::collections::BinaryHeap<std::cmp::Reverse<(String, usize)>> =
        lower_names(list)
            .into_iter()
            .zip(0..)
            .map(std::cmp::Reverse)
            .collect();
    std::iter::from_fn(|| heap.pop().map(|std::cmp::Reverse((_, at))| at)).collect()
}

fn sort_grouped(list: &[Process]) -> Vec<usize> {
    let mut groups = std::collections::BTreeMap::<String, Vec<usize>>::new();
    for (at, name) in lower_names(list).into_iter().enumerate() {
        groups.entry(name).or_default().push(at);
    }
    groups.into_values().flatten().collect()
}

/// Fixture names are at most 16 NUL-free ASCII bytes.
fn sort_packed_u128(list: &[Process]) -> Vec<usize> {
    let mut order = identity(list);
    order.sort_by_cached_key(|&at| {
        let mut key = [0_u8; 16];
        for (slot, byte) in key.iter_mut().zip(list[at].name.bytes()) {
            *slot = byte.to_ascii_lowercase();
        }
        u128::from_be_bytes(key)
    });
    order
}

fn sort_unique_ranks(list: &[Process]) -> Vec<usize> {
    let keys = lower_names(list);
    let mut unique: Vec<&str> = keys.iter().map(String::as_str).collect();
    unique.sort_unstable();
    unique.dedup();
    let ranks: HashMap<&str, usize> = unique.into_iter().zip(0..).collect();
    let mut order = identity(list);
    order.sort_by_key(|&at| ranks[keys[at].as_str()]);
    order
}

type Sort = fn(&[Process]) -> Vec<usize>;

/// Fixture CPU shares are non-negative, so their bit patterns order like the values.
fn cpu_keys(list: &[Process]) -> impl Iterator<Item = (u64, u32)> + '_ {
    list.iter().map(|p| (p.cpu.to_bits(), p.pid))
}

fn ascending(pids: impl Iterator<Item = u32>) -> Vec<u32> {
    let mut hot: Vec<u32> = pids.collect();
    hot.sort_unstable();
    hot
}

fn hot_stable_sort(list: &[Process]) -> Vec<u32> {
    let mut ranked: Vec<&Process> = list.iter().collect();
    ranked.sort_by(|a, b| b.cpu.total_cmp(&a.cpu));
    ascending(ranked.into_iter().take(HOT_COUNT).map(|p| p.pid))
}

fn hot_min_heap(list: &[Process]) -> Vec<u32> {
    let mut heap = std::collections::BinaryHeap::with_capacity(HOT_COUNT + 1);
    for key in cpu_keys(list) {
        heap.push(std::cmp::Reverse(key));
        if heap.len() > HOT_COUNT {
            heap.pop();
        }
    }
    ascending(heap.into_iter().map(|std::cmp::Reverse((_, pid))| pid))
}

fn hot_max_heap(list: &[Process]) -> Vec<u32> {
    let mut heap: std::collections::BinaryHeap<(u64, u32)> = cpu_keys(list).collect();
    ascending(std::iter::from_fn(|| heap.pop().map(|(_, pid)| pid)).take(HOT_COUNT))
}

fn hot_bounded_insertion(list: &[Process]) -> Vec<u32> {
    let mut top: Vec<(u64, u32)> = Vec::with_capacity(HOT_COUNT + 1);
    for key in cpu_keys(list) {
        let at = top.partition_point(|&held| held > key);
        if at < HOT_COUNT {
            top.insert(at, key);
            top.truncate(HOT_COUNT);
        }
    }
    ascending(top.into_iter().map(|(_, pid)| pid))
}

fn hot_btree_set(list: &[Process]) -> Vec<u32> {
    let mut top = std::collections::BTreeSet::new();
    for key in cpu_keys(list) {
        top.insert(key);
        if top.len() > HOT_COUNT {
            top.pop_first();
        }
    }
    ascending(top.into_iter().map(|(_, pid)| pid))
}

/// Fixture CPU shares are tenths below 100, so one bucket per tenth is exact.
fn hot_counting_buckets(list: &[Process]) -> Vec<u32> {
    let mut buckets = vec![Vec::new(); 1000];
    for p in list {
        buckets[(p.cpu * 10.0).round() as usize].push(p.pid);
    }
    ascending(buckets.into_iter().rev().flatten().take(HOT_COUNT))
}

fn hot_threshold_filter(list: &[Process]) -> Vec<u32> {
    if list.len() <= HOT_COUNT {
        return ascending(list.iter().map(|p| p.pid));
    }
    let mut values: Vec<u64> = list.iter().map(|p| p.cpu.to_bits()).collect();
    let cut = *values
        .select_nth_unstable_by(HOT_COUNT - 1, |a, b| b.cmp(a))
        .1;
    let mut ties = HOT_COUNT - cpu_keys(list).filter(|&(cpu, _)| cpu > cut).count();
    let mut hot = Vec::with_capacity(HOT_COUNT);
    for (cpu, pid) in cpu_keys(list) {
        if cpu > cut {
            hot.push(pid);
        } else if cpu == cut && ties > 0 {
            hot.push(pid);
            ties -= 1;
        }
    }
    ascending(hot.into_iter())
}

fn hot_packed_u128(list: &[Process]) -> Vec<u32> {
    let mut packed: Vec<u128> = cpu_keys(list)
        .map(|(cpu, pid)| (u128::from(cpu) << 32) | u128::from(pid))
        .collect();
    packed.sort_unstable();
    ascending(
        packed
            .into_iter()
            .rev()
            .take(HOT_COUNT)
            .map(|key| key as u32),
    )
}

type Hot = fn(&[Process]) -> Vec<u32>;

/// Which of several equal-CPU pids is picked is unspecified; the picked shares are not.
fn shares(list: &[Process], hot: &[u32]) -> Vec<u64> {
    let mut shares: Vec<u64> = hot
        .iter()
        .map(|&pid| list[pid as usize - 1].cpu.to_bits())
        .collect();
    shares.sort_unstable();
    shares
}

const MAX_DEPTH: u32 = 32;

fn walk_depths(list: &mut [Process], parent_of: impl Fn(u32) -> Option<u32>) {
    for p in list {
        p.depth = std::iter::successors(parent_of(p.ppid), |&parent| parent_of(parent))
            .take(MAX_DEPTH as usize)
            .count() as u32;
    }
}

fn depths_btree(list: &mut [Process]) {
    let parents: std::collections::BTreeMap<u32, u32> =
        list.iter().map(|p| (p.pid, p.ppid)).collect();
    walk_depths(list, |pid| parents.get(&pid).copied());
}

fn depths_dense_table(list: &mut [Process]) {
    let max = list.iter().map(|p| p.pid).max().unwrap_or(0);
    let mut parents = vec![None; max as usize + 1];
    for p in list.iter() {
        parents[p.pid as usize] = Some(p.ppid);
    }
    walk_depths(list, |pid| parents.get(pid as usize).copied().flatten());
}

fn depths_split_arrays(list: &mut [Process]) {
    let pids: Vec<u32> = list.iter().map(|p| p.pid).collect();
    let ppids: Vec<u32> = list.iter().map(|p| p.ppid).collect();
    walk_depths(list, |pid| {
        pids.binary_search(&pid).ok().map(|at| ppids[at])
    });
}

/// The fixture's pids are contiguous from the first one.
fn depths_offset_index(list: &mut [Process]) {
    let first = list.first().map_or(0, |p| p.pid);
    let ppids: Vec<u32> = list.iter().map(|p| p.ppid).collect();
    walk_depths(list, |pid| {
        let at = pid.checked_sub(first)?;
        ppids.get(at as usize).copied()
    });
}

/// Parents have lower pids than children in the fixture, so one forward pass settles all.
fn depths_forward_memo(list: &mut [Process]) {
    for at in 0..list.len() {
        let (done, rest) = list.split_at_mut(at);
        let p = &mut rest[0];
        p.depth = done
            .binary_search_by_key(&p.ppid, |q| q.pid)
            .map_or(0, |parent| (done[parent].depth + 1).min(MAX_DEPTH));
    }
}

fn depths_memo_map(list: &mut [Process]) {
    let mut depths = HashMap::<u32, u32>::with_capacity(list.len());
    for p in list {
        p.depth = depths
            .get(&p.ppid)
            .map_or(0, |&depth| (depth + 1).min(MAX_DEPTH));
        depths.insert(p.pid, p.depth);
    }
}

fn depths_parent_indices(list: &mut [Process]) {
    let index: HashMap<u32, usize> = list.iter().map(|p| p.pid).zip(0..).collect();
    let up: Vec<Option<usize>> = list.iter().map(|p| index.get(&p.ppid).copied()).collect();
    for (at, p) in list.iter_mut().enumerate() {
        p.depth = std::iter::successors(up[at], |&parent| up[parent])
            .take(MAX_DEPTH as usize)
            .count() as u32;
    }
}

fn depths_recursive(list: &mut [Process]) {
    fn depth(list: &[Process], ppid: u32, budget: u32) -> u32 {
        if budget == 0 {
            return 0;
        }
        list.binary_search_by_key(&ppid, |p| p.pid)
            .map_or(0, |at| 1 + depth(list, list[at].ppid, budget - 1))
    }
    for at in 0..list.len() {
        list[at].depth = depth(list, list[at].ppid, MAX_DEPTH);
    }
}

type Depths = fn(&mut [Process]);

fn depth_values(list: &[Process]) -> Vec<u32> {
    list.iter().map(|p| p.depth).collect()
}

#[test]
#[ignore = "benchmark"]
fn bench_tree_search_sort_variants() {
    let searches: [(&str, Search); 8] = [
        ("byte_windows", search_windows),
        ("ascii_lowercase", search_ascii_lower),
        ("reused_buffer", search_reused_buffer),
        ("first_byte_scan", search_first_byte),
        ("horspool", search_horspool),
        ("kmp", search_kmp),
        ("bitap", search_bitap),
        ("rolling_word", search_rolling_word),
    ];
    let sorts: [(&str, Sort); 7] = [
        ("precomputed_keys", sort_precomputed_keys),
        ("key_pairs", sort_key_pairs),
        ("btree_set", sort_btree_set),
        ("binary_heap", sort_binary_heap),
        ("grouped", sort_grouped),
        ("packed_u128", sort_packed_u128),
        ("unique_ranks", sort_unique_ranks),
    ];
    let hots: [(&str, Hot); 8] = [
        ("stable_sort", hot_stable_sort),
        ("min_heap", hot_min_heap),
        ("max_heap", hot_max_heap),
        ("bounded_insertion", hot_bounded_insertion),
        ("btree_set", hot_btree_set),
        ("counting_buckets", hot_counting_buckets),
        ("threshold_filter", hot_threshold_filter),
        ("packed_u128", hot_packed_u128),
    ];
    let depths: [(&str, Depths); 8] = [
        ("btree_parent_map", depths_btree),
        ("dense_table", depths_dense_table),
        ("split_arrays", depths_split_arrays),
        ("offset_index", depths_offset_index),
        ("forward_memo", depths_forward_memo),
        ("memo_map", depths_memo_map),
        ("parent_indices", depths_parent_indices),
        ("recursive", depths_recursive),
    ];
    for count in SCALES {
        let mut list = processes(count);
        let hits = list
            .iter()
            .filter(|p| contains_folded(&p.command, NEEDLE))
            .count();
        for (name, search) in searches {
            assert_eq!(search(&list), hits, "{name}");
            bench("tm_search", name, count, || {
                black_box(search(black_box(&list)));
            });
        }
        let mut order = identity(&list);
        order.sort_by(|&a, &b| folded_cmp(&list[a].name, &list[b].name));
        for (name, sort) in sorts {
            assert_eq!(sort(&list), order, "{name}");
            bench("tm_sort_name", name, count, || {
                black_box(sort(black_box(&list)));
            });
        }
        let (mut hot, mut ranked) = (Vec::new(), Vec::new());
        hot_pids_into(&mut hot, &mut ranked, &list);
        let expected = shares(&list, &hot);
        for (name, select) in hots {
            assert_eq!(shares(&list, &select(&list)), expected, "{name}");
            bench("tm_hot_set", name, count, || {
                black_box(select(black_box(&list)));
            });
        }
        assign_depths(&mut list);
        let expected = depth_values(&list);
        for (name, assign) in depths {
            for p in &mut list {
                p.depth = u32::MAX;
            }
            assign(&mut list);
            assert_eq!(depth_values(&list), expected, "{name}");
            bench("tm_depths", name, count, || {
                assign(black_box(&mut list));
            });
        }
    }
}

type Memory = (u64, u64, u64, u64);

/// Order of the values handed to `finish_memory`.
const MEMORY_KEYS: [&str; 7] = [
    "MemTotal",
    "MemAvailable",
    "MemFree",
    "Buffers",
    "Cached",
    "SwapTotal",
    "SwapFree",
];

fn finish_memory(values: [Option<u64>; 7]) -> Memory {
    let [
        total,
        available,
        free,
        buffers,
        cached,
        swap_total,
        swap_free,
    ] = values;
    let total = total.unwrap_or(0);
    let available = available.unwrap_or_else(|| {
        free.unwrap_or(0)
            .saturating_add(buffers.unwrap_or(0))
            .saturating_add(cached.unwrap_or(0))
            .min(total)
    });
    let swap_total = swap_total.unwrap_or(0);
    (
        total,
        total.saturating_sub(available),
        swap_total,
        swap_total.saturating_sub(swap_free.unwrap_or(0)),
    )
}

fn kib(value: &str) -> Option<u64> {
    value.split_ascii_whitespace().next()?.parse().ok()
}

fn fields_of(text: &str) -> impl Iterator<Item = (&str, u64)> {
    text.lines().filter_map(|line| {
        let (key, value) = line.split_once(':')?;
        Some((key, kib(value)?))
    })
}

fn memory_hash_map(text: &str) -> Memory {
    let map: HashMap<&str, u64> = fields_of(text).collect();
    finish_memory(MEMORY_KEYS.map(|key| map.get(key).copied()))
}

fn memory_btree_map(text: &str) -> Memory {
    let map: std::collections::BTreeMap<&str, u64> = fields_of(text).collect();
    finish_memory(MEMORY_KEYS.map(|key| map.get(key).copied()))
}

fn memory_indexed_slots(text: &str) -> Memory {
    let mut values = [None; 7];
    for (key, value) in fields_of(text) {
        if let Some(at) = MEMORY_KEYS.iter().position(|&wanted| wanted == key) {
            values[at] = Some(value);
        }
    }
    finish_memory(values)
}

fn memory_scan_per_key(text: &str) -> Memory {
    finish_memory(MEMORY_KEYS.map(|key| {
        text.lines()
            .find_map(|line| line.strip_prefix(key)?.strip_prefix(':'))
            .and_then(kib)
    }))
}

fn memory_substring_find(text: &str) -> Memory {
    let padded = format!("\n{text}");
    finish_memory(MEMORY_KEYS.map(|key| {
        let pattern = format!("\n{key}:");
        let at = padded.find(&pattern)? + pattern.len();
        kib(&padded[at..])
    }))
}

fn memory_byte_parser(text: &str) -> Memory {
    let mut values = [None; 7];
    for line in text.as_bytes().split(|&byte| byte == b'\n') {
        let Some(colon) = line.iter().position(|&byte| byte == b':') else {
            continue;
        };
        let Some(at) = MEMORY_KEYS
            .iter()
            .position(|key| key.as_bytes() == &line[..colon])
        else {
            continue;
        };
        let mut digits = line[colon + 1..]
            .iter()
            .skip_while(|byte| !byte.is_ascii_digit())
            .take_while(|byte| byte.is_ascii_digit())
            .peekable();
        if digits.peek().is_some() {
            values[at] = Some(digits.fold(0, |n, &d| n * 10 + u64::from(d - b'0')));
        }
    }
    finish_memory(values)
}

fn memory_token_pairs(text: &str) -> Memory {
    let mut values = [None; 7];
    let mut tokens = text.split_ascii_whitespace();
    while let Some(token) = tokens.next() {
        let Some(key) = token.strip_suffix(':') else {
            continue;
        };
        if let Some(at) = MEMORY_KEYS.iter().position(|&wanted| wanted == key) {
            values[at] = tokens.next().and_then(|v| v.parse().ok());
        }
    }
    finish_memory(values)
}

fn memory_sorted_search(text: &str) -> Memory {
    let mut fields: Vec<(&str, u64)> = fields_of(text).collect();
    fields.sort_unstable();
    finish_memory(MEMORY_KEYS.map(|key| {
        let at = fields.binary_search_by_key(&key, |&(name, _)| name).ok()?;
        Some(fields[at].1)
    }))
}

type ParseMemory = fn(&str) -> Memory;

type Net = (u64, u64, usize);

fn add_interface(totals: Net, (rx, tx): (u64, u64)) -> Net {
    (
        totals.0.saturating_add(rx),
        totals.1.saturating_add(tx),
        totals.2 + 1,
    )
}

fn counters_of(line: &str) -> Option<(u64, u64)> {
    let (name, counters) = line.split_once(':')?;
    if !is_physical_interface(name.trim()) {
        return None;
    }
    let mut fields = counters.split_ascii_whitespace();
    Some((fields.next()?.parse().ok()?, fields.nth(7)?.parse().ok()?))
}

fn net_for_loop(text: &str) -> Net {
    let mut totals = (0, 0, 0);
    for line in text.lines().skip(2) {
        if let Some(counters) = counters_of(line) {
            totals = add_interface(totals, counters);
        }
    }
    totals
}

fn net_collected(text: &str) -> Net {
    let all: Vec<(u64, u64)> = text.lines().skip(2).filter_map(counters_of).collect();
    all.into_iter().fold((0, 0, 0), add_interface)
}

fn net_reverse_lines(text: &str) -> Net {
    let body = text.lines().count().saturating_sub(2);
    text.lines()
        .rev()
        .take(body)
        .filter_map(counters_of)
        .fold((0, 0, 0), add_interface)
}

fn net_newline_split(text: &str) -> Net {
    text.split_terminator('\n')
        .skip(2)
        .filter_map(counters_of)
        .fold((0, 0, 0), add_interface)
}

fn net_field_vector(text: &str) -> Net {
    text.lines()
        .skip(2)
        .filter_map(|line| {
            let fields: Vec<&str> = line
                .split(|c: char| c == ':' || c.is_ascii_whitespace())
                .filter(|field| !field.is_empty())
                .collect();
            if !is_physical_interface(fields.first()?) {
                return None;
            }
            Some((fields.get(1)?.parse().ok()?, fields.get(9)?.parse().ok()?))
        })
        .fold((0, 0, 0), add_interface)
}

fn net_field_array(text: &str) -> Net {
    text.lines()
        .skip(2)
        .filter_map(|line| {
            let mut words = line.split([':', ' ']).filter(|field| !field.is_empty());
            if !is_physical_interface(words.next()?) {
                return None;
            }
            let mut fields = [""; 9];
            for slot in &mut fields {
                *slot = words.next()?;
            }
            Some((fields[0].parse().ok()?, fields[8].parse().ok()?))
        })
        .fold((0, 0, 0), add_interface)
}

fn net_byte_digits(text: &str) -> Net {
    fn value(field: &[u8]) -> Option<u64> {
        field.iter().try_fold(0_u64, |n, &byte| {
            let digit = byte.checked_sub(b'0').filter(|&d| d < 10)?;
            n.checked_mul(10)?.checked_add(u64::from(digit))
        })
    }
    text.as_bytes()
        .split(|&byte| byte == b'\n')
        .skip(2)
        .filter_map(|line| {
            let colon = line.iter().rposition(|&byte| byte == b':')?;
            let name = std::str::from_utf8(&line[..colon]).ok()?;
            if !is_physical_interface(name.trim()) {
                return None;
            }
            let mut fields = line[colon + 1..]
                .split(u8::is_ascii_whitespace)
                .filter(|field| !field.is_empty());
            Some((value(fields.next()?)?, value(fields.nth(7)?)?))
        })
        .fold((0, 0, 0), add_interface)
}

fn net_match_indices(text: &str) -> Net {
    text.match_indices(':')
        .filter_map(|(colon, _)| {
            let start = text[..colon].rfind('\n').map_or(0, |at| at + 1);
            let line = text[start..].split('\n').next()?;
            counters_of(line)
        })
        .fold((0, 0, 0), add_interface)
}

fn net_column_sums(text: &str) -> Net {
    let (rx, tx): (Vec<u64>, Vec<u64>) = text.lines().skip(2).filter_map(counters_of).unzip();
    let count = rx.len();
    (
        rx.into_iter().fold(0, u64::saturating_add),
        tx.into_iter().fold(0, u64::saturating_add),
        count,
    )
}

type ParseNet = fn(&str) -> Net;

/// (total, busy) of the aggregate line; per-core pairs go to the vector.
type ParseStat = fn(&str, &mut Vec<(u64, u64)>) -> (u64, u64);

fn ticks_of(values: &[u64]) -> Option<(u64, u64)> {
    if values.len() < 4 {
        return None;
    }
    let total = values
        .iter()
        .try_fold(0_u64, |sum, &value| sum.checked_add(value))?;
    let idle = values[3].checked_add(values.get(4).copied().unwrap_or(0))?;
    Some((total, total.checked_sub(idle)?))
}

fn stat_lines<'a>(
    mut lines: impl Iterator<Item = &'a str>,
    cores: &mut Vec<(u64, u64)>,
    parse: impl Fn(&str) -> Option<(u64, u64)>,
) -> (u64, u64) {
    cores.clear();
    let total = lines.next().and_then(&parse).unwrap_or_default();
    cores.extend(lines.filter_map(parse));
    total
}

fn cpu_lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines().take_while(|line| line.starts_with("cpu"))
}

fn line_collect(line: &str) -> Option<(u64, u64)> {
    let values: Vec<u64> = line
        .split_ascii_whitespace()
        .skip(1)
        .take(8)
        .map(str::parse)
        .collect::<Result<_, _>>()
        .ok()?;
    ticks_of(&values)
}

fn line_array(line: &str) -> Option<(u64, u64)> {
    let mut values = [0_u64; 8];
    let mut count = 0;
    for (slot, field) in values.iter_mut().zip(line.split_ascii_whitespace().skip(1)) {
        *slot = field.parse().ok()?;
        count += 1;
    }
    ticks_of(&values[..count])
}

fn line_space_split(line: &str) -> Option<(u64, u64)> {
    let mut fields = line.split(' ').filter(|field| !field.is_empty()).skip(1);
    let mut values = [0_u64; 8];
    for slot in &mut values {
        *slot = fields.next()?.parse().ok()?;
    }
    ticks_of(&values)
}

fn line_running_sum(line: &str) -> Option<(u64, u64)> {
    let (mut total, mut idle) = (0_u64, 0_u64);
    for (at, field) in line.split_ascii_whitespace().skip(1).take(8).enumerate() {
        let value: u64 = field.parse().ok()?;
        total = total.checked_add(value)?;
        if at == 3 || at == 4 {
            idle += value;
        }
    }
    Some((total, total.checked_sub(idle)?))
}

fn line_bytes(line: &str) -> Option<(u64, u64)> {
    let mut values = [0_u64; 8];
    let mut fields = line
        .as_bytes()
        .split(u8::is_ascii_whitespace)
        .filter(|field| !field.is_empty())
        .skip(1);
    for slot in &mut values {
        *slot = fields.next()?.iter().try_fold(0_u64, |n, &byte| {
            let digit = byte.checked_sub(b'0').filter(|&d| d < 10)?;
            n.checked_mul(10)?.checked_add(u64::from(digit))
        })?;
    }
    ticks_of(&values)
}

fn stat_collect(text: &str, cores: &mut Vec<(u64, u64)>) -> (u64, u64) {
    stat_lines(cpu_lines(text), cores, line_collect)
}

fn stat_array(text: &str, cores: &mut Vec<(u64, u64)>) -> (u64, u64) {
    stat_lines(cpu_lines(text), cores, line_array)
}

fn stat_space_split(text: &str, cores: &mut Vec<(u64, u64)>) -> (u64, u64) {
    stat_lines(cpu_lines(text), cores, line_space_split)
}

fn stat_running_sum(text: &str, cores: &mut Vec<(u64, u64)>) -> (u64, u64) {
    stat_lines(cpu_lines(text), cores, line_running_sum)
}

fn stat_byte_digits(text: &str, cores: &mut Vec<(u64, u64)>) -> (u64, u64) {
    stat_lines(cpu_lines(text), cores, line_bytes)
}

fn stat_newline_split(text: &str, cores: &mut Vec<(u64, u64)>) -> (u64, u64) {
    let lines = text
        .split_terminator('\n')
        .take_while(|line| line.as_bytes().starts_with(b"cpu"));
    stat_lines(lines, cores, line_array)
}

fn stat_find_newline(text: &str, cores: &mut Vec<(u64, u64)>) -> (u64, u64) {
    let mut rest = text;
    let lines = std::iter::from_fn(move || {
        if !rest.starts_with("cpu") {
            return None;
        }
        let (line, tail) = rest.split_once('\n').unwrap_or((rest, ""));
        rest = tail;
        Some(line)
    });
    stat_lines(lines, cores, line_array)
}

fn stat_prefix_slice(text: &str, cores: &mut Vec<(u64, u64)>) -> (u64, u64) {
    let end = text.find("\nintr").unwrap_or(text.len());
    stat_lines(text[..end].lines(), cores, line_array)
}

#[test]
#[ignore = "benchmark"]
fn bench_system_file_variants() {
    let meminfo: String = MEMORY_KEYS
        .iter()
        .chain(&[
            "SwapCached",
            "Active",
            "Inactive",
            "Dirty",
            "Writeback",
            "AnonPages",
            "Mapped",
        ])
        .map(|key| format!("{key}:       16318024 kB\n"))
        .collect();
    let memories: [(&str, ParseMemory); 8] = [
        ("hash_map_tuple", memory_hash_map),
        ("btree_map", memory_btree_map),
        ("indexed_slots", memory_indexed_slots),
        ("scan_per_key", memory_scan_per_key),
        ("substring_find", memory_substring_find),
        ("byte_parser", memory_byte_parser),
        ("token_pairs", memory_token_pairs),
        ("sorted_search", memory_sorted_search),
    ];
    let expected = memory(&meminfo);
    for (name, parse) in memories {
        assert_eq!(parse(&meminfo), expected, "{name}");
        bench("tm_meminfo", name, 14, || {
            black_box(parse(black_box(&meminfo)));
        });
    }
    let nets: [(&str, ParseNet); 9] = [
        ("for_loop", net_for_loop),
        ("collected", net_collected),
        ("reverse_lines", net_reverse_lines),
        ("newline_split", net_newline_split),
        ("field_vector", net_field_vector),
        ("field_array", net_field_array),
        ("byte_digits", net_byte_digits),
        ("match_indices", net_match_indices),
        ("column_sums", net_column_sums),
    ];
    for interfaces in [3, 200] {
        let mut net = String::from("Inter-| Receive | Transmit\n face |bytes packets|bytes\n");
        for i in 0..interfaces {
            net.push_str(&format!(
                "  enp{i}s0: 123456789 1000 0 0 0 0 0 0 987654 900 0 0 0 0 0 0\n"
            ));
        }
        let totals = parse_net_dev(&net);
        let expected = (totals.rx, totals.tx, totals.interfaces);
        for (name, parse) in nets {
            assert_eq!(parse(&net), expected, "{name}");
            bench("tm_net_dev", name, interfaces, || {
                black_box(parse(black_box(&net)));
            });
        }
    }
    let stats: [(&str, ParseStat); 8] = [
        ("collect_values", stat_collect),
        ("value_array", stat_array),
        ("space_split", stat_space_split),
        ("running_sum", stat_running_sum),
        ("byte_digits", stat_byte_digits),
        ("newline_split", stat_newline_split),
        ("split_once_cursor", stat_find_newline),
        ("prefix_slice", stat_prefix_slice),
    ];
    for cores in [8, 256] {
        let mut text = String::from("cpu  100 2 300 4000 50 6 7 8 0 0\n");
        for i in 0..cores {
            text.push_str(&format!("cpu{i} 100 2 300 4000 50 6 7 8 0 0\n"));
        }
        text.push_str("intr 12345 0 0 0\nctxt 999\n");
        let mut current = Vec::new();
        let total = load_cpu_into(&text, &mut current);
        let current: Vec<(u64, u64)> = current.iter().map(|c| (c.total, c.busy)).collect();
        for (name, parse) in stats {
            let mut out = Vec::new();
            assert_eq!(parse(&text, &mut out), (total.total, total.busy), "{name}");
            assert_eq!(out, current, "{name}");
            bench("tm_proc_stat", name, cores, || {
                black_box(parse(black_box(&text), &mut out).0);
            });
        }
    }
}
