//! Benchmarks of the instrumentation that sits on every hot path, and of the memory report parser.
//!
#![allow(deprecated, clippy::semicolon_if_nothing_returned)] // bench scaffolding

use std::cell::Cell;
use std::collections::BTreeMap;
use std::hint::black_box;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, Once, OnceLock, PoisonError, RwLock};
use std::time::{Duration, Instant};

use crate::{
    CounterPoint, ProfilePoint, SmapsSummary, enabled, parse_smaps_text, record_elapsed,
    record_phase, start,
};

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}
use harness::bench;

/// Run without `FLAMEWM_PROFILE`, so these are the costs every user pays.
#[test]
#[ignore = "benchmark"]
fn bench_disabled_spans() {
    bench("prof_span", "current_start", 1, || {
        black_box(start(black_box("bench_span")));
    });
    let point = ProfilePoint::new("bench_point");
    bench("prof_span", "current_bound_point", 1, || {
        black_box(point.start());
    });
    bench("prof_span", "record_elapsed", 1, || {
        record_elapsed("bench_elapsed", black_box(Duration::from_micros(3)));
    });
    bench("prof_span", "record_phase", 1, || {
        record_phase("input_dispatch", black_box(3_000));
    });
    bench("prof_span", "instant_now_pair", 1, || {
        black_box(Instant::now().elapsed());
    });
    let counter = CounterPoint::new("bench_counter");
    bench("prof_counter", "current", 1, || counter.increment());
    let atomic = AtomicU64::new(0);
    bench("prof_counter", "bare_atomic", 1, || {
        black_box(atomic.fetch_add(1, Ordering::Relaxed));
    });
}

#[test]
#[ignore = "benchmark"]
fn bench_smaps() {
    let rollup = "Rss: 41234 kB\nPss: 22000 kB\nShared_Clean: 100 kB\nShared_Dirty: 4 kB\n\
                  Private_Clean: 500 kB\nPrivate_Dirty: 9000 kB\nSwap: 0 kB\n";
    for repeat in [1, 500] {
        let text = rollup.repeat(repeat);
        bench("prof_smaps", "current", repeat, || {
            black_box(parse_smaps_text(black_box(&text)));
        });
    }
}

type Gate = fn() -> bool;

fn gate_call() -> bool {
    enabled()
}

fn gate_once_lock() -> bool {
    static FLAG: OnceLock<bool> = OnceLock::new();
    *FLAG.get_or_init(enabled)
}

fn gate_lazy_lock() -> bool {
    static FLAG: LazyLock<bool> = LazyLock::new(enabled);
    *FLAG
}

fn gate_tri_state() -> bool {
    static STATE: AtomicU8 = AtomicU8::new(0);
    match STATE.load(Ordering::Relaxed) {
        0 => {
            let on = enabled();
            STATE.store(1 + u8::from(on), Ordering::Relaxed);
            on
        }
        state => state == 2,
    }
}

fn gate_two_atomics() -> bool {
    static READY: AtomicBool = AtomicBool::new(false);
    static ON: AtomicBool = AtomicBool::new(false);
    if !READY.load(Ordering::Acquire) {
        ON.store(enabled(), Ordering::Relaxed);
        READY.store(true, Ordering::Release);
    }
    ON.load(Ordering::Relaxed)
}

fn gate_thread_cell() -> bool {
    thread_local! {
        static FLAG: Cell<Option<bool>> = const { Cell::new(None) };
    }
    FLAG.get().unwrap_or_else(|| {
        let on = enabled();
        FLAG.set(Some(on));
        on
    })
}

fn gate_thread_lazy() -> bool {
    thread_local! {
        static FLAG: bool = enabled();
    }
    FLAG.with(|on| *on)
}

fn gate_once() -> bool {
    static ONCE: Once = Once::new();
    static ON: AtomicBool = AtomicBool::new(false);
    ONCE.call_once(|| ON.store(enabled(), Ordering::Relaxed));
    ON.load(Ordering::Relaxed)
}

fn gate_mutex() -> bool {
    static FLAG: Mutex<Option<bool>> = Mutex::new(None);
    *FLAG
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get_or_insert_with(enabled)
}

fn gate_rw_lock() -> bool {
    static FLAG: RwLock<Option<bool>> = RwLock::new(None);
    let seen = *FLAG.read().unwrap_or_else(PoisonError::into_inner);
    seen.unwrap_or_else(|| {
        *FLAG
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .get_or_insert_with(enabled)
    })
}

const GATES: [(&str, Gate); 10] = [
    ("direct", gate_call),
    ("once_lock", gate_once_lock),
    ("lazy_lock", gate_lazy_lock),
    ("tri_state", gate_tri_state),
    ("two_atomics", gate_two_atomics),
    ("thread_cell", gate_thread_cell),
    ("thread_lazy", gate_thread_lazy),
    ("once", gate_once),
    ("mutex", gate_mutex),
    ("rw_lock", gate_rw_lock),
];

/// A disabled span is a gate test and an inert guard; `None` stands for that guard.
#[test]
#[ignore = "benchmark"]
fn bench_span_gates() {
    for (name, gate) in GATES {
        assert_eq!(gate(), enabled(), "{name}");
        assert_eq!(gate(), enabled(), "{name} cached");
        bench("prof_span", name, 1, || {
            black_box(gate().then(Instant::now));
        });
    }
}

type Count = fn(bool, &AtomicU64);

fn count_option(on: bool, value: &AtomicU64) {
    if let Some(slot) = on.then_some(value) {
        slot.fetch_add(1, Ordering::Relaxed);
    }
}

fn count_branch(on: bool, value: &AtomicU64) {
    if on {
        value.fetch_add(1, Ordering::Relaxed);
    }
}

fn count_unconditional_add(on: bool, value: &AtomicU64) {
    value.fetch_add(u64::from(on), Ordering::Relaxed);
}

fn count_sentinel(on: bool, value: &AtomicU64) {
    let index = if on { 0 } else { usize::MAX };
    if index != usize::MAX {
        std::slice::from_ref(value)[index].fetch_add(1, Ordering::Relaxed);
    }
}

fn count_slice_get(on: bool, value: &AtomicU64) {
    if let Some(slot) = std::slice::from_ref(value).get(usize::from(!on)) {
        slot.fetch_add(1, Ordering::Relaxed);
    }
}

fn count_dummy_slot(on: bool, value: &AtomicU64) {
    static DUMMY: AtomicU64 = AtomicU64::new(0);
    let slot = if on { value } else { &DUMMY };
    slot.fetch_add(1, Ordering::Relaxed);
}

fn count_enum(on: bool, value: &AtomicU64) {
    enum Slot<'a> {
        Off,
        On(&'a AtomicU64),
    }
    match if on { Slot::On(value) } else { Slot::Off } {
        Slot::Off => {}
        Slot::On(slot) => {
            slot.fetch_add(1, Ordering::Relaxed);
        }
    }
}

fn count_fn_table(on: bool, value: &AtomicU64) {
    fn skip(_: &AtomicU64) {}
    fn add(value: &AtomicU64) {
        value.fetch_add(1, Ordering::Relaxed);
    }
    let table: [fn(&AtomicU64); 2] = [skip, add];
    table[usize::from(on)](value);
}

fn count_iterator(on: bool, value: &AtomicU64) {
    for slot in std::iter::repeat_n(value, usize::from(on)) {
        slot.fetch_add(1, Ordering::Relaxed);
    }
}

fn count_fetch_update(on: bool, value: &AtomicU64) {
    let _ = value.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |seen| {
        on.then(|| seen.wrapping_add(1))
    });
}

const COUNTS: [(&str, Count); 10] = [
    ("option", count_option),
    ("branch", count_branch),
    ("unconditional_add", count_unconditional_add),
    ("sentinel", count_sentinel),
    ("slice_get", count_slice_get),
    ("dummy_slot", count_dummy_slot),
    ("enum", count_enum),
    ("fn_table", count_fn_table),
    ("iterator", count_iterator),
    ("fetch_update", count_fetch_update),
];

#[test]
#[ignore = "benchmark"]
fn bench_counter_variants() {
    for (name, count) in COUNTS {
        for on in [false, true] {
            let value = AtomicU64::new(0);
            for _ in 0..3 {
                count(on, &value);
            }
            assert_eq!(value.load(Ordering::Relaxed), 3 * u64::from(on), "{name}");
        }
        let value = AtomicU64::new(0);
        bench("prof_counter", name, 1, || {
            count(black_box(enabled()), &value)
        });
    }
}

type Smaps = fn(&str) -> SmapsSummary;

fn token_value(rest: &str) -> u64 {
    rest.split_whitespace()
        .next()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
}

fn add(mut sum: SmapsSummary, key: &str, value: u64) -> SmapsSummary {
    let field = match key {
        "Pss" => &mut sum.pss_kb,
        "Rss" => &mut sum.rss_kb,
        "Swap" => &mut sum.swap_kb,
        _ => return sum,
    };
    *field = field.saturating_add(value);
    sum
}

fn pairs(text: &str) -> impl Iterator<Item = (&str, &str)> {
    text.lines()
        .filter_map(|line| line.trim_start().split_once(':'))
}

fn smaps_fold(text: &str) -> SmapsSummary {
    pairs(text).fold(SmapsSummary::default(), |sum, (key, rest)| {
        add(sum, key, token_value(rest))
    })
}

fn smaps_reverse(text: &str) -> SmapsSummary {
    pairs(text)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .fold(SmapsSummary::default(), |sum, (key, rest)| {
            add(sum, key, token_value(rest))
        })
}

fn smaps_strip_prefix(text: &str) -> SmapsSummary {
    let mut sum = SmapsSummary::default();
    for line in text.split('\n').map(str::trim_start) {
        for key in ["Pss", "Rss", "Swap"] {
            if let Some(rest) = line.strip_prefix(key).and_then(|r| r.strip_prefix(':')) {
                sum = add(sum, key, token_value(rest));
            }
        }
    }
    sum
}

fn smaps_three_passes(text: &str) -> SmapsSummary {
    let total = |wanted: &str| {
        pairs(text)
            .filter(|(key, _)| *key == wanted)
            .map(|(_, rest)| token_value(rest))
            .fold(0u64, u64::saturating_add)
    };
    SmapsSummary {
        pss_kb: total("Pss"),
        rss_kb: total("Rss"),
        swap_kb: total("Swap"),
    }
}

/// Parses the value only for the three wanted keys.
fn smaps_lazy_value(text: &str) -> SmapsSummary {
    pairs(text)
        .filter(|(key, _)| matches!(*key, "Pss" | "Rss" | "Swap"))
        .fold(SmapsSummary::default(), |sum, (key, rest)| {
            add(sum, key, token_value(rest))
        })
}

fn smaps_find_loop(text: &str) -> SmapsSummary {
    let mut sum = SmapsSummary::default();
    let mut remaining = text;
    while !remaining.is_empty() {
        let (line, tail) = remaining.split_once('\n').unwrap_or((remaining, ""));
        remaining = tail;
        if let Some(colon) = line.find(':') {
            sum = add(
                sum,
                line[..colon].trim_start(),
                token_value(&line[colon + 1..]),
            );
        }
    }
    sum
}

fn smaps_btree(text: &str) -> SmapsSummary {
    let mut totals = BTreeMap::new();
    for (key, rest) in pairs(text) {
        let total: &mut u64 = totals.entry(key).or_default();
        *total = total.saturating_add(token_value(rest));
    }
    let total = |key: &str| totals.get(key).copied().unwrap_or(0);
    SmapsSummary {
        pss_kb: total("Pss"),
        rss_kb: total("Rss"),
        swap_kb: total("Swap"),
    }
}

fn smaps_trim_split(text: &str) -> SmapsSummary {
    pairs(text).fold(SmapsSummary::default(), |sum, (key, rest)| {
        let rest = rest.trim_start();
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        add(sum, key, rest[..end].parse().unwrap_or(0))
    })
}

fn smaps_split_terminator(text: &str) -> SmapsSummary {
    let mut sum = SmapsSummary::default();
    for line in text.split_terminator('\n') {
        let mut parts = line.splitn(2, ':');
        if let (Some(key), Some(rest)) = (parts.next(), parts.next()) {
            sum = add(sum, key.trim_start(), token_value(rest));
        }
    }
    sum
}

fn smaps_recursive_chunks(text: &str) -> SmapsSummary {
    let lines: Vec<&str> = text.lines().collect();
    lines
        .chunks(64)
        .map(|chunk| smaps_fold(&chunk.join("\n")))
        .fold(SmapsSummary::default(), |sum, part| SmapsSummary {
            pss_kb: sum.pss_kb.saturating_add(part.pss_kb),
            rss_kb: sum.rss_kb.saturating_add(part.rss_kb),
            swap_kb: sum.swap_kb.saturating_add(part.swap_kb),
        })
}

const SMAPS: [(&str, Smaps); 10] = [
    ("fold", smaps_fold),
    ("reverse", smaps_reverse),
    ("strip_prefix", smaps_strip_prefix),
    ("three_passes", smaps_three_passes),
    ("lazy_value", smaps_lazy_value),
    ("find_loop", smaps_find_loop),
    ("btree", smaps_btree),
    ("trim_split", smaps_trim_split),
    ("split_terminator", smaps_split_terminator),
    ("chunks", smaps_recursive_chunks),
];

#[test]
#[ignore = "benchmark"]
fn bench_smaps_variants() {
    let rollup = "Rss: 41234 kB\nPss: 22000 kB\nShared_Clean: 100 kB\nShared_Dirty: 4 kB\n\
                  Private_Clean: 500 kB\nPrivate_Dirty: 9000 kB\nSwap: 0 kB\n";
    let odd = "  Pss:\t+7 kB\r\nSwapPss: 9 kB\nRss:\nSwap: x\nPss : 3\nno colon\n\
               Rss: 18446744073709551615\nRss: 1";
    for text in [rollup, odd, ""] {
        for (name, parse) in SMAPS {
            assert_eq!(parse(text), parse_smaps_text(text), "{name} {text:?}");
        }
    }
    for repeat in [1, 500] {
        let text = rollup.repeat(repeat);
        for (name, parse) in SMAPS {
            bench("prof_smaps", name, repeat, || {
                black_box(parse(black_box(&text)));
            });
        }
    }
}
