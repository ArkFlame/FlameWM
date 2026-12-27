use super::sync::COMPACT_CARD_WIDTH;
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
            tick: None,
            sample_due: None,
            uptime_due: None,
            sync_key: None,
            custom_needs: Vec::new(),
            obscured: false,
            covered: false,
            game_mode: false,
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
        self.refresh_custom_needs();
        if self.obscured {
            self.due = None;
            self.sample_due = None;
            self.uptime_due = None;
            self.wake.set(None);
            return;
        }
        // One pass decides both the sampling need and the tick rate; the old code walked the
        // widget list twice for the same kinds.
        let (mut sampling, mut uptime, mut second, mut minute, mut day) =
            (false, false, false, false, false);
        for widget in self.store.widgets() {
            match widget.kind {
                WidgetKind::Cpu
                | WidgetKind::Memory
                | WidgetKind::Ring
                | WidgetKind::History
                | WidgetKind::Network => sampling = true,
                // A custom card wakes only for the placeholders its template names. Every clock
                // placeholder renders at minute (or coarser) resolution, so it needs the minute
                // tick, never the 1 Hz one. A date-only template changes just at local midnight.
                WidgetKind::Custom => {
                    let needs = self.custom_needs_for(widget.id);
                    sampling |= needs.cpu || needs.memory;
                    uptime |= needs.uptime;
                    minute |= needs.minute;
                    day |= needs.clock && !needs.minute;
                }
                WidgetKind::Clock => match clock_tick(widget) {
                    Some(TickRate::Second) => second = true,
                    Some(TickRate::Minute) => minute = true,
                    Some(TickRate::Day) => day = true,
                    None => {}
                },
                // A calendar's cells depend only on the date, which changes at local midnight.
                WidgetKind::Calendar => day = true,
                _ => {}
            }
        }
        self.sample_due = sampling.then(|| self.sample_due.unwrap_or(now));
        // Uptime-only cards leave the 4 s stat cadence alone: their text changes once a minute
        // (hourly past one day), so they wake at that boundary. When a stat sampler is already
        // running it refreshes uptime too, and no second deadline is needed.
        self.uptime_due = (uptime && !sampling).then(|| {
            // Unknown value (not sampled yet, or the last read failed): retry on a bounded one
            // second delay. A near-zero deadline here would fire again at once on every poll
            // whenever the read keeps failing, which spins the reactor.
            const UPTIME_RETRY_MS: u64 = 1_000;
            let delay_ms = if self.samples.uptime_seconds.is_none() {
                UPTIME_RETRY_MS
            } else {
                match uptime_centiseconds() {
                    Some(centis) => ms_until_uptime_text_change(centis),
                    // Unreadable /proc/uptime with a cached value: slow check, never a zero deadline.
                    None => 60_000,
                }
            };
            Instant::now() + Duration::from_millis(delay_ms)
        });
        let rate = if second {
            Some(TickRate::Second)
        } else if minute {
            Some(TickRate::Minute)
        } else if day {
            Some(TickRate::Day)
        } else {
            None
        };
        self.tick = rate;
        self.due = rate.map(|rate| {
            // Each boundary is recomputed from the wall clock on every arm, so a DST shift or a
            // time-zone change is picked up by the next arm. The deadline itself is monotonic: a
            // suspend that spans a boundary delays that tick until the next arm or wake.
            let delay_ms = match rate {
                TickRate::Second | TickRate::Minute => {
                    let epoch_ms = (flamewm_api::clock::unix_nanos() / 1_000_000) as u64;
                    wall_clock_delay_ms(epoch_ms, rate == TickRate::Second)
                }
                TickRate::Day => ms_until_next_local_midnight(Local::now()),
            };
            // Anchor the monotonic deadline after the wall-clock read. Reading it first can put
            // the deadline a few microseconds before the displayed boundary, so the tick paints
            // the previous value and stays stale until the following minute or second.
            let clock_now = Instant::now();
            clock_now + Duration::from_millis(delay_ms.max(1))
        });
        self.wake.set(
            [self.due, self.sample_due, self.uptime_due]
                .into_iter()
                .flatten()
                .min(),
        );
    }

    pub(super) fn sample(&mut self) {
        if self.obscured {
            return;
        }
        self.refresh_custom_needs();
        // One pass decides every metric: four separate scans walked the same widget list and
        // re-matched the same kinds for each flag.
        let (mut cpu, mut memory, mut network, mut uptime) = (false, false, false, false);
        for widget in self.store.widgets() {
            match widget.kind {
                WidgetKind::Custom => {
                    let needs = self.custom_needs_for(widget.id);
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
        // An uptime-only refresh (from `uptime_due`) must not start the 4 s stat cadence.
        self.sample_due = (cpu || memory || network).then(|| Instant::now() + SAMPLE_INTERVAL);
    }

    /// O(1): the generation is bumped by `Samples::commit` only when a refresh changes drawn
    /// output, so a sync records and compares one integer.
    pub(super) fn sample_key(&self) -> SampleKey {
        SampleKey(self.samples.generation)
    }

    /// Parse only new or changed templates and discard entries for removed widgets.
    pub(super) fn refresh_custom_needs(&mut self) {
        let widgets = self.store.widgets();
        self.custom_needs.retain(|entry| {
            widgets
                .iter()
                .any(|widget| widget.id == entry.widget && widget.kind == WidgetKind::Custom)
        });
        for widget in widgets
            .iter()
            .take(MAX_WIDGETS)
            .filter(|widget| widget.kind == WidgetKind::Custom)
        {
            if let Some(entry) = self
                .custom_needs
                .iter_mut()
                .find(|entry| entry.widget == widget.id)
            {
                if entry.template != widget.template {
                    entry.template.clone_from(&widget.template);
                    entry.needs = custom_needs(&widget.template);
                }
            } else {
                self.custom_needs.push(CustomNeedsEntry {
                    widget: widget.id,
                    template: widget.template.clone(),
                    needs: custom_needs(&widget.template),
                });
            }
        }
    }

    pub(super) fn custom_needs_for(&self, widget: u32) -> CustomNeeds {
        self.custom_needs
            .iter()
            .find(|entry| entry.widget == widget)
            .map_or_else(CustomNeeds::default, |entry| entry.needs)
    }

    /// True when no drawn sample value changed since `key` was taken.
    pub(super) fn key_is_current(key: SampleKey, samples: &Samples) -> bool {
        key.0 == samples.generation
    }

    /// Serializes on the UI turn and queues the write. The quarantine read and the fsync run on the
    /// save worker; a failure is logged there.
    pub(crate) fn persist(&self) {
        let text = flamewm_widgets_core::widgets::serialize(&self.store);
        let path = self.path.clone();
        let job_path = path.clone();
        flamewm_api::disk_io::submit(
            path,
            "widget state",
            Box::new(move || flamewm_widgets_core::widgets::persist_serialized(&job_path, &text)),
        );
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
    /// Any wall-clock placeholder (`%time%`, `%date%`, `%weekday%`, `%day%`).
    pub(super) clock: bool,
    /// `%time%` alone renders hours and minutes, so it changes each minute.
    pub(super) minute: bool,
    pub(super) cpu: bool,
    pub(super) memory: bool,
    pub(super) uptime: bool,
}

impl CustomNeeds {
    pub(super) fn any_sample(self) -> bool {
        self.cpu || self.memory || self.uptime
    }
}

/// Finest wall-clock boundary a clock card's drawn content crosses. Mirrors what `sync_clock`
/// and `sync_analog` write: an analog face always draws a second hand, a digital card changes at
/// the minute only while it shows the time, and a date-only card changes at local midnight. A
/// card that draws neither (time hidden and the date hidden on a compact card) needs no tick.
pub(super) fn clock_tick(widget: &Widget) -> Option<TickRate> {
    if is_analog(widget) {
        return Some(TickRate::Second);
    }
    let compact = widget.rect.width < COMPACT_CARD_WIDTH;
    let show_time = widget.flag("showTime");
    let show_date = widget.flag("showDate") && !compact;
    if show_time {
        Some(if widget.flag("showSeconds") {
            TickRate::Second
        } else {
            TickRate::Minute
        })
    } else if show_date {
        Some(TickRate::Day)
    } else {
        None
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
            && match name {
                name if ["time", "date", "weekday", "day"]
                    .iter()
                    .any(|value| name.eq_ignore_ascii_case(value)) =>
                {
                    needs.clock = true;
                    needs.minute |= name.eq_ignore_ascii_case("time");
                    true
                }
                name if name.eq_ignore_ascii_case("cpu") => {
                    needs.cpu = true;
                    true
                }
                name if name.eq_ignore_ascii_case("memory") || name.eq_ignore_ascii_case("ram") => {
                    needs.memory = true;
                    true
                }
                name if name.eq_ignore_ascii_case("uptime") => {
                    needs.uptime = true;
                    true
                }
                name if ["username", "user", "hostname", "host"]
                    .iter()
                    .any(|value| name.eq_ignore_ascii_case(value)) =>
                {
                    true
                }
                _ => false,
            };
        // A consumed token skips its closing `%`; anything else resumes at that `%`, as the
        // expander does, so `%nope%time%` still finds `time`.
        rest = if known { &after[end + 1..] } else { after };
    }
    needs
}
