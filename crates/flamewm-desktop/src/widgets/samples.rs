use super::*;
use std::collections::hash_map::DefaultHasher;
use std::fmt::Write as _;
use std::hash::{Hash, Hasher};
use std::io::Read;

#[derive(Debug, Default)]
pub(super) struct Samples {
    pub(super) cpu_previous: Option<CpuTimes>,
    pub(super) cpu_percent: Option<u8>,
    pub(super) cpu_count: usize,
    pub(super) cpu_history: VecDeque<u8>,
    pub(super) memory: Option<MemoryUsage>,
    pub(super) memory_history: VecDeque<u8>,
    pub(super) uptime_seconds: Option<u64>,
    pub(super) net_previous: Option<(u64, u64, Instant)>,
    pub(super) net_rx_history: VecDeque<u64>,
    pub(super) net_tx_history: VecDeque<u64>,
    proc_buffer: String,
    /// Hash of the drawn values recorded by the last `commit`.
    drawn: u64,
    /// Bumped by `commit` only when the drawn values differ from `drawn`.
    pub(super) generation: u64,
}

/// Sums non-loopback received and transmitted bytes from `/proc/net/dev`.
pub(super) fn parse_net_dev(text: &str) -> Option<(u64, u64)> {
    let mut totals = None;
    for line in text.lines().skip(2) {
        let Some((name, fields)) = line.split_once(':') else {
            continue;
        };
        if name.trim() == "lo" {
            continue;
        }
        // Only the first and ninth parseable fields are read; collecting every interface field
        // into a Vec allocated once per network sample was wasted work on an idle desktop.
        let mut parsed = fields
            .split_whitespace()
            .filter_map(|field| field.parse::<u64>().ok());
        let rx = parsed.next();
        let tx = parsed.nth(7);
        if let (Some(rx), Some(tx)) = (rx, tx) {
            let (sum_rx, sum_tx) = totals.unwrap_or((0u64, 0u64));
            totals = Some((sum_rx.saturating_add(rx), sum_tx.saturating_add(tx)));
        }
    }
    totals
}

pub(super) fn push_rate(history: &mut VecDeque<u64>, value: u64) {
    if history.len() == HISTORY_LEN {
        history.pop_front();
    }
    history.push_back(value);
}

/// Scales rates to percentages of the largest sample in view, so the graph autoscales.
pub(super) fn scale_rates(history: &VecDeque<u64>) -> VecDeque<u8> {
    let peak = history.iter().copied().max().unwrap_or(0).max(1);
    history
        .iter()
        .map(|rate| (u128::from(*rate) * 100 / u128::from(peak)) as u8)
        .collect()
}

pub(super) fn push_history(history: &mut VecDeque<u8>, value: Option<u8>) {
    if let Some(value) = value {
        if history.len() == HISTORY_LEN {
            history.pop_front();
        }
        history.push_back(value);
    }
}

impl Samples {
    /// Records a new generation when the drawn values changed. Every refresh ends here; tests
    /// call it after editing fields directly.
    pub(super) fn commit(&mut self) {
        let drawn = self.drawn_fingerprint();
        if drawn != self.drawn {
            self.drawn = drawn;
            self.generation = self.generation.wrapping_add(1);
        }
    }

    /// Hash of exactly what the UI draws: percent, GiB text, uptime and graph points. Histories
    /// hash as drawn; network rates hash after `scale_rates`, the same function sync draws with.
    /// Hash collisions could suppress a repaint; at 64 bits this is accepted.
    fn drawn_fingerprint(&self) -> u64 {
        struct HashWriter<'a>(&'a mut DefaultHasher);
        impl std::fmt::Write for HashWriter<'_> {
            fn write_str(&mut self, text: &str) -> std::fmt::Result {
                self.0.write(text.as_bytes());
                Ok(())
            }
        }
        let mut hasher = DefaultHasher::new();
        self.cpu_percent.hash(&mut hasher);
        self.cpu_count.hash(&mut hasher);
        self.memory.is_some().hash(&mut hasher);
        if let Some(memory) = self.memory {
            memory.percent().hash(&mut hasher);
            let _ = write!(
                HashWriter(&mut hasher),
                "{:.1}|{:.1}",
                memory.used_kib() as f64 / 1_048_576.0,
                memory.total_kib as f64 / 1_048_576.0
            );
        }
        self.uptime_seconds
            .map(format_uptime)
            .unwrap_or_default()
            .hash(&mut hasher);
        self.cpu_history.hash(&mut hasher);
        self.memory_history.hash(&mut hasher);
        for history in [&self.net_rx_history, &self.net_tx_history] {
            let peak = history.iter().copied().max().unwrap_or(0).max(1);
            history.len().hash(&mut hasher);
            for rate in history {
                ((u128::from(*rate) * 100 / u128::from(peak)) as u8).hash(&mut hasher);
            }
        }
        hasher.finish()
    }

    /// Pushes download and upload byte rates since the previous refresh.
    pub(super) fn refresh_network(&mut self, now: Instant) {
        self.proc_buffer.clear();
        let Some(totals) = fs::File::open("/proc/net/dev")
            .and_then(|mut file| file.read_to_string(&mut self.proc_buffer))
            .ok()
            .and_then(|_| parse_net_dev(&self.proc_buffer))
        else {
            return;
        };
        if let Some((rx, tx, at)) = self.net_previous {
            let seconds = now.duration_since(at).as_secs_f64().max(0.001);
            let rate = |now: u64, before: u64| {
                (now.saturating_sub(before) as f64 / seconds).round() as u64
            };
            push_rate(&mut self.net_rx_history, rate(totals.0, rx));
            push_rate(&mut self.net_tx_history, rate(totals.1, tx));
        }
        self.net_previous = Some((totals.0, totals.1, now));
    }

    pub(super) fn refresh(&mut self, cpu: bool, memory: bool, network: bool, uptime: bool) {
        if cpu {
            self.proc_buffer.clear();
            if fs::File::open("/proc/stat")
                .and_then(|mut file| file.read_to_string(&mut self.proc_buffer))
                .is_ok()
            {
                let current = parse_cpu_times(&self.proc_buffer);
                if let (Some(previous), Some(current)) = (self.cpu_previous, current) {
                    self.cpu_percent = cpu_percent(previous, current).or(self.cpu_percent);
                }
                self.cpu_previous = current.or(self.cpu_previous);
                // The core count does not change while the session runs, so parse it once.
                if self.cpu_count == 0 {
                    self.cpu_count = count_cpus(&self.proc_buffer);
                }
                push_history(&mut self.cpu_history, self.cpu_percent);
            }
        }
        if memory {
            self.proc_buffer.clear();
            self.memory = fs::File::open("/proc/meminfo")
                .and_then(|mut file| file.read_to_string(&mut self.proc_buffer))
                .ok()
                .and_then(|_| parse_meminfo(&self.proc_buffer));
            push_history(
                &mut self.memory_history,
                self.memory.and_then(MemoryUsage::percent),
            );
        }
        if network {
            self.refresh_network(Instant::now());
        }
        if uptime {
            self.proc_buffer.clear();
            self.uptime_seconds = fs::File::open("/proc/uptime")
                .and_then(|mut file| file.read_to_string(&mut self.proc_buffer))
                .ok()
                .and_then(|_| {
                    self.proc_buffer
                        .split_whitespace()
                        .next()?
                        .parse::<f64>()
                        .ok()
                        .map(|seconds| seconds as u64)
                });
        }
        self.commit();
    }
}

/// Current `/proc/uptime` in centiseconds, truncated like the sampler's whole-second floor. Read
/// on every arm of an uptime-only card, so the deadline follows the kernel clock across suspend.
thread_local! {
    /// Reused read buffer: `uptime_centiseconds` runs on every arm of an uptime-only card.
    static UPTIME_TEXT: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

pub(super) fn uptime_centiseconds() -> Option<u64> {
    UPTIME_TEXT.with(|buffer| {
        let mut text = buffer.borrow_mut();
        text.clear();
        fs::File::open("/proc/uptime")
            .and_then(|mut file| file.read_to_string(&mut text))
            .ok()?;
        let seconds = text.split_whitespace().next()?.parse::<f64>().ok()?;
        (seconds.is_finite() && seconds >= 0.0).then_some((seconds * 100.0) as u64)
    })
}

/// Milliseconds until `format_uptime` next renders different text. Below one day the text is
/// `Nm` or `Nh Mm`, so it changes every minute; from one day on it is `Nd Hh`, changing hourly.
/// Mirrors `flamewm_widgets_core::widget_text::format_uptime`; keep both in step.
pub(super) fn ms_until_uptime_text_change(uptime_centis: u64) -> u64 {
    const MINUTE_CENTIS: u64 = 60 * 100;
    const HOUR_CENTIS: u64 = 60 * MINUTE_CENTIS;
    const DAY_CENTIS: u64 = 24 * HOUR_CENTIS;
    let step = if uptime_centis >= DAY_CENTIS {
        HOUR_CENTIS
    } else {
        MINUTE_CENTIS
    };
    // Work from the remainder instead of constructing the next absolute boundary: a malformed
    // or saturated `/proc/uptime` value near `u64::MAX` must not overflow the multiplication.
    (step - uptime_centis % step) * 10
}

#[cfg(test)]
mod generation_tests {
    use super::*;

    fn memory(total_kib: u64, available_kib: u64) -> Option<MemoryUsage> {
        Some(MemoryUsage {
            total_kib,
            available_kib,
        })
    }

    #[test]
    fn equal_samples_keep_the_generation() {
        let mut samples = Samples::default();
        samples.commit();
        let first = samples.generation;
        samples.commit();
        assert_eq!(
            samples.generation, first,
            "unchanged samples must not repaint"
        );
    }

    #[test]
    fn one_pushed_graph_point_bumps_the_generation() {
        let mut samples = Samples::default();
        samples.commit();
        let before = samples.generation;
        push_history(&mut samples.cpu_history, Some(42));
        samples.commit();
        assert_ne!(samples.generation, before, "a new graph point repaints");
    }

    #[test]
    fn quantized_identical_values_keep_the_generation() {
        let mut samples = Samples {
            memory: memory(8 * 1_048_576, 4 * 1_048_576),
            ..Samples::default()
        };
        samples.net_rx_history = VecDeque::from([100u64, 200]);
        samples.commit();
        let before = samples.generation;
        // One KiB more total and used renders the same percent and GiB text.
        samples.memory = memory(8 * 1_048_576 + 1, 4 * 1_048_576 + 1);
        // Rates change in bytes but scale to the same graph points.
        samples.net_rx_history = VecDeque::from([200u64, 400]);
        samples.commit();
        assert_eq!(samples.generation, before);
    }

    #[test]
    fn drawn_memory_text_bumps_the_generation() {
        let mut samples = Samples {
            memory: memory(8 * 1_048_576, 4 * 1_048_576),
            ..Samples::default()
        };
        samples.commit();
        let before = samples.generation;
        samples.memory = memory(8 * 1_048_576, 2 * 1_048_576);
        samples.commit();
        assert_ne!(samples.generation, before);
    }

    #[test]
    fn huge_counter_rates_scale_without_overflow() {
        // A counter jump near u64::MAX must keep the peak at 100 and never wrap.
        let history = VecDeque::from([u64::MAX, 1]);
        assert_eq!(scale_rates(&history), VecDeque::from([100u8, 0]));
    }
}
