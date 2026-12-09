use super::*;

impl WidgetState {
    pub(crate) fn new(store: WidgetStore, path: PathBuf) -> Self {
        Self {
            store,
            path,
            gesture: None,
            slot_overlay: false,
            editing: None,
            samples: Samples::default(),
            media: MediaSnapshot::default(),
            mpris: None,
            media_dirty: false,
            wake: WakeDeadline::default(),
            due: None,
            sample_due: None,
            sync_key: None,
            obscured: false,
            pending_pointer: None,
            rings: [None; MAX_WIDGETS],
            graphs: std::array::from_fn(|_| None),
            faces: [None; MAX_WIDGETS],
            analog_labels: [None; MAX_WIDGETS],
            username: std::env::var("USER")
                .ok()
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| "friend".to_owned()),
            hostname: fs::read_to_string("/proc/sys/kernel/hostname")
                .map(|name| name.trim().to_owned())
                .unwrap_or_default(),
        }
    }

    pub(crate) fn attach_wake(&mut self, wake: WakeDeadline) {
        self.wake = wake;
        self.arm(Instant::now());
    }

    pub(super) fn arm(&mut self, now: Instant) {
        // One pass decides both the sampling need and the tick rate; the old code walked the
        // widget list twice for the same kinds.
        let (mut sampling, mut second, mut minute) = (false, false, false);
        for widget in self.store.widgets() {
            match widget.kind {
                WidgetKind::Cpu
                | WidgetKind::Memory
                | WidgetKind::Ring
                | WidgetKind::History
                | WidgetKind::Network => sampling = true,
                // A custom card wakes only for the placeholders its template names.
                WidgetKind::Custom => {
                    let needs = custom_needs(&widget.template);
                    sampling |= needs.any_sample();
                    second |= needs.clock;
                }
                WidgetKind::Clock => {
                    if widget.flag("showSeconds") || is_analog(widget) {
                        second = true;
                    } else {
                        minute = true;
                    }
                }
                WidgetKind::Calendar => minute = true,
                _ => {}
            }
        }
        self.sample_due = sampling.then(|| self.sample_due.unwrap_or(now));
        let rate = if second {
            Some(TickRate::Second)
        } else if minute {
            Some(TickRate::Minute)
        } else {
            None
        };
        self.due = rate.map(|rate| {
            let epoch_ms = (flamewm_api::clock::unix_nanos() / 1_000_000) as u64;
            // Anchor the monotonic deadline after the wall-clock read. Reading it first can put
            // the deadline a few microseconds before the displayed boundary, so the tick paints
            // the previous value and stays stale until the following minute or second.
            let clock_now = Instant::now();
            clock_now
                + Duration::from_millis(
                    wall_clock_delay_ms(epoch_ms, rate == TickRate::Second).max(1),
                )
        });
        self.wake
            .set([self.due, self.sample_due].into_iter().flatten().min());
    }

    pub(super) fn sample(&mut self) {
        // One pass decides every metric: four separate scans walked the same widget list and
        // re-matched the same kinds for each flag.
        let (mut cpu, mut memory, mut network, mut uptime) = (false, false, false, false);
        for widget in self.store.widgets() {
            match widget.kind {
                WidgetKind::Custom => {
                    let needs = custom_needs(&widget.template);
                    cpu |= needs.cpu;
                    memory |= needs.memory;
                    uptime |= needs.uptime;
                }
                WidgetKind::Network => network = true,
                WidgetKind::Cpu => cpu = true,
                WidgetKind::Memory => memory = true,
                WidgetKind::History | WidgetKind::Ring => {
                    cpu = true;
                    memory = true;
                }
                _ => {}
            }
        }
        self.samples.refresh(cpu, memory, network, uptime);
        self.sample_due = Some(Instant::now() + SAMPLE_INTERVAL);
    }

    pub(super) fn sample_key(&self) -> SampleKey {
        let samples = &self.samples;
        SampleKey {
            cpu_percent: samples.cpu_percent,
            cpu_count: samples.cpu_count,
            memory: memory_key(samples.memory),
            uptime_seconds: samples.uptime_seconds,
            cpu_history: samples.cpu_history.clone(),
            memory_history: samples.memory_history.clone(),
            net_rx_history: scale_rates(&samples.net_rx_history),
            net_tx_history: scale_rates(&samples.net_tx_history),
        }
    }

    /// True when the stored sample key already describes the live samples, compared without
    /// cloning a single history or formatting a single value.
    pub(super) fn key_is_current(key: &SampleKey, samples: &Samples) -> bool {
        key.cpu_percent == samples.cpu_percent
            && key.cpu_count == samples.cpu_count
            && memory_is_current(key.memory, samples.memory)
            && key.uptime_seconds == samples.uptime_seconds
            && key.cpu_history == samples.cpu_history
            && key.memory_history == samples.memory_history
            && rates_match(&key.net_rx_history, &samples.net_rx_history)
            && rates_match(&key.net_tx_history, &samples.net_tx_history)
    }

    pub(crate) fn persist(&self) {
        if let Err(error) = flamewm_widgets_core::widgets::persist(&self.path, &self.store) {
            super::super::log_limit::emit(
                "widget state save failed",
                format_args!("desktop: widget state save failed: {error:?}"),
            );
        }
    }

    pub(crate) fn is_editing(&self) -> bool {
        self.editing.is_some()
    }

    pub(super) fn has_media_widget(&self) -> bool {
        self.store
            .widgets()
            .iter()
            .any(|widget| widget.kind == WidgetKind::Media)
    }

    pub(super) fn set_media(&mut self, snapshot: MediaSnapshot) {
        if self.media != snapshot {
            self.media = snapshot;
            self.media_dirty |= self.has_media_widget();
        }
    }
}

/// Which live inputs a custom template reads. Mirrors `expand_placeholders` in
/// `flamewm_widgets_core::widget_text`: `%name%` with an ASCII alphanumeric or `_` name, matched
/// case-insensitively against the same `Placeholders::lookup` names.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct CustomNeeds {
    pub(super) clock: bool,
    pub(super) cpu: bool,
    pub(super) memory: bool,
    pub(super) uptime: bool,
}

impl CustomNeeds {
    pub(super) fn any_sample(self) -> bool {
        self.cpu || self.memory || self.uptime
    }
}

pub(super) fn custom_needs(template: &str) -> CustomNeeds {
    let mut needs = CustomNeeds::default();
    let mut rest = template;
    while let Some(start) = rest.find('%') {
        let after = &rest[start + 1..];
        let Some(end) = after.find('%') else {
            break;
        };
        let name = &after[..end];
        let known = name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
            && match name.to_ascii_lowercase().as_str() {
                "time" | "date" | "weekday" | "day" => {
                    needs.clock = true;
                    true
                }
                "cpu" => {
                    needs.cpu = true;
                    true
                }
                "memory" | "ram" => {
                    needs.memory = true;
                    true
                }
                "uptime" => {
                    needs.uptime = true;
                    true
                }
                // username, hostname and unknown names are static text for this purpose.
                _ => false,
            };
        // A consumed token skips its closing `%`; anything else resumes at that `%`, as the
        // expander does, so `%nope%time%` still finds `time`.
        rest = if known { &after[end + 1..] } else { after };
    }
    needs
}

/// Numeric memory inputs of one sample; the drawn text is a pure function of these.
pub(super) fn memory_key(memory: Option<MemoryUsage>) -> Option<(Option<u8>, u64, u64)> {
    memory.map(|memory| (memory.percent(), memory.used_kib(), memory.total_kib))
}

/// True when the drawn memory text (percent, used and total) is unchanged. Raw readings are
/// compared first; formatting runs only when they differ, so a skipped sync allocates nothing.
fn memory_is_current(stored: Option<(Option<u8>, u64, u64)>, memory: Option<MemoryUsage>) -> bool {
    match (stored, memory) {
        (None, None) => true,
        (Some((percent, used, total)), Some(memory)) => {
            let live = (memory.percent(), memory.used_kib(), memory.total_kib);
            live == (percent, used, total)
                || (live.0 == percent
                    && format_gib(live.1) == format_gib(used)
                    && format_gib(live.2) == format_gib(total))
        }
        _ => false,
    }
}

/// Compares drawn graph points against the raw history without rebuilding the scaled copy.
fn rates_match(stored: &VecDeque<u8>, source: &VecDeque<u64>) -> bool {
    if stored.len() != source.len() {
        return false;
    }
    let peak = source.iter().copied().max().unwrap_or(0).max(1);
    stored
        .iter()
        .zip(source)
        .all(|(drawn, rate)| *drawn == (rate * 100 / peak) as u8)
}
