//! Default-device selection and the stream-restore rewrite that follows it.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use flamewm_api::system::AudioEndpointKind;
use libpulse_binding as pulse;
use pulse::callbacks::ListResult;
use pulse::context::Context;
use pulse::context::ext_stream_restore::{Info as StreamRestoreInfo, StreamRestore};

use super::{Hub, is_monitor_source_name, lock, mark_full, monitor_source_ids};

/// Which server default a selection replaces. The output and input paths share one body; only
/// the server calls, the stream-restore entry prefix and the stream kind differ.
#[derive(Clone, Copy)]
pub(super) enum DefaultRole {
    Sink,
    Source,
}

impl DefaultRole {
    pub(super) const fn kind(self) -> AudioEndpointKind {
        match self {
            Self::Sink => AudioEndpointKind::Sink,
            Self::Source => AudioEndpointKind::Source,
        }
    }

    /// The word used in messages: `output` or `input`.
    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Sink => "output",
            Self::Source => "input",
        }
    }

    /// Stream-restore entries are named after the stream kind they restore.
    const fn restore_prefix(self) -> &'static str {
        match self {
            Self::Sink => "sink-input-by",
            Self::Source => "source-output-by",
        }
    }
}

/// Sets the server default and rewrites the stream-restore device of every app entry, as
/// `PulseAudioQt`'s `Context::setDefaultSink` / `setDefaultSource` do. It then moves every
/// playing stream of that kind to the selection (a playback stream for an output, a capture stream
/// for an input). A capture stream that records a monitor source is not a microphone and stays
/// on its monitor. That last step is a WM choice, not Plasma behaviour: plasma-pa moves streams
/// only when the user picks a device for one stream, and does not auto-select new devices. The
/// optional restore extension may be unavailable on a particular server.
pub(super) fn select_default_device(
    context: &mut Context,
    role: DefaultRole,
    name: &str,
    hub: &Hub,
) {
    let mut pending = Some((
        context.stream_restore(),
        context.stream_restore(),
        context.introspect(),
        context.introspect(),
    ));
    let target = name.to_owned();
    let hub = hub.clone();
    let on_set = move |succeeded: bool| {
        if !succeeded {
            eprintln!(
                "flamewm-integrations-linux: PulseAudio default {} write rejected",
                role.label()
            );
            mark_full(&hub);
            return;
        }
        let Some((mut restore_reader, mut restore_writer, stream_list, mut stream_mover)) =
            pending.take()
        else {
            return;
        };
        let restore_target = target.clone();
        let restore_hub = hub.clone();
        let mut rewrites: Vec<StreamRestoreInfo<'static>> = Vec::new();
        // Once the server rejected the read, a further read on this connection would only add one
        // rejected request per default selection. Stream moves below still run without it.
        let reads_allowed = lock(&hub.restore_refusals).reads_allowed();
        let _restore = reads_allowed.then(|| {
            restore_reader.read(move |result| match result {
                ListResult::Item(info) => {
                    if let Some(entry) = restore_rewrite(role, info, &restore_target) {
                        rewrites.push(entry);
                    }
                }
                ListResult::End => {
                    let batch = std::mem::take(&mut rewrites);
                    write_restore_batch(&mut restore_writer, &restore_hub, &restore_target, batch);
                }
                ListResult::Error => {
                    lock(&restore_hub.restore_refusals).note_extension_missing();
                    if !STREAM_RESTORE_UNAVAILABLE_LOGGED.swap(true, Ordering::Relaxed) {
                        eprintln!("flamewm-integrations-linux: stream restore unavailable");
                    }
                }
            })
        });
        let stream_target = target.clone();
        let _streams: Box<dyn std::any::Any> = match role {
            DefaultRole::Sink => Box::new(stream_list.get_sink_input_info_list(move |result| {
                if let ListResult::Item(info) = result {
                    let _move = stream_mover.move_sink_input_by_name(
                        info.index,
                        &stream_target,
                        Some(Box::new(report_stream_move)),
                    );
                }
            })),
            DefaultRole::Source => {
                let monitors = monitor_source_ids(&hub);
                Box::new(stream_list.get_source_output_info_list(move |result| {
                    if let ListResult::Item(info) = result
                        && !monitors.contains(&info.source)
                    {
                        let _move = stream_mover.move_source_output_by_name(
                            info.index,
                            &stream_target,
                            Some(Box::new(report_stream_move)),
                        );
                    }
                }))
            }
        };
        mark_full(&hub);
    };
    let _operation = match role {
        DefaultRole::Sink => context.set_default_sink(name, on_set),
        DefaultRole::Source => context.set_default_source(name, on_set),
    };
}

/// Set once the server reports the stream-restore extension missing, so the notice is logged once
/// per process rather than on every default change.
static STREAM_RESTORE_UNAVAILABLE_LOGGED: AtomicBool = AtomicBool::new(false);

/// The stream-restore entry to write back for one stored entry, or `None` when the entry is not an
/// app stream of this role, already targets `target`, or (for an input) is a recorder of a monitor
/// source, which must keep its monitor. The monitor test is `is_monitor_source_name`, the same rule
/// the stream-move branch applies to live source outputs.
fn restore_rewrite(
    role: DefaultRole,
    entry: &StreamRestoreInfo<'_>,
    target: &str,
) -> Option<StreamRestoreInfo<'static>> {
    let is_app_entry = entry
        .name
        .as_deref()
        .is_some_and(|name| name.starts_with(role.restore_prefix()));
    if !is_app_entry {
        return None;
    }
    let device = entry.device.as_deref();
    if device == Some(target) {
        return None;
    }
    if matches!(role, DefaultRole::Source) && device.is_some_and(is_monitor_source_name) {
        return None;
    }
    let mut rewritten = entry.to_owned();
    rewritten.device = Some(Cow::Owned(target.to_owned()));
    Some(rewritten)
}

/// Writes every rewritten stream-restore entry of one read in a single call. Entries the server
/// refused recently for this target are left out until their cooldown ends. A rejection starts that
/// cooldown and is logged with the entries and the context's last error code, at most once per
/// log interval.
fn write_restore_batch(
    writer: &mut StreamRestore,
    hub: &Hub,
    target: &str,
    mut batch: Vec<StreamRestoreInfo<'static>>,
) {
    let now = Instant::now();
    {
        let refusals = lock(&hub.restore_refusals);
        batch.retain(|entry| {
            !entry
                .name
                .as_deref()
                .is_some_and(|name| refusals.is_cooling(name, target, now))
        });
    }
    if batch.is_empty() {
        return;
    }
    let names: Vec<String> = batch
        .iter()
        .filter_map(|entry| entry.name.as_deref().map(str::to_owned))
        .collect();
    let refs: Vec<&StreamRestoreInfo<'_>> = batch.iter().collect();
    let refused_target = target.to_owned();
    let hub = hub.clone();
    let _write = writer.write(
        pulse::proplist::UpdateMode::Replace,
        &refs,
        true,
        move |ok| {
            if ok {
                return;
            }
            let Some(skipped) =
                lock(&hub.restore_refusals).refuse(&names, &refused_target, Instant::now())
            else {
                return;
            };
            let errno = hub
                .context
                .upgrade()
                .and_then(|slot| {
                    let context = slot.try_borrow().ok()?;
                    context.as_ref().and_then(|c| c.errno().to_string())
                })
                .unwrap_or_else(|| "unavailable".to_owned());
            let skipped_note = if skipped == 0 {
                String::new()
            } else {
                format!("; {skipped} earlier refusals not logged")
            };
            eprintln!(
                "flamewm-integrations-linux: stream restore update rejected for {names:?} (errno: {errno}){skipped_note}"
            );
        },
    );
}

/// Cooldown before an entry the server refused is sent to the same target again.
pub(super) const RESTORE_REFUSAL_COOLDOWN: Duration = Duration::from_secs(60);
/// Shortest gap between two logged stream-restore refusals. Refusals inside the gap are counted
/// and reported on the next logged line.
pub(super) const RESTORE_REFUSAL_LOG_INTERVAL: Duration = Duration::from_secs(60);

/// Stream-restore entries the server refused, keyed by entry name, with the target the refused
/// write carried and the instant the cooldown ends. Shared by every default selection on one hub,
/// so a refusal stops the same rewrite from being sent again on each later selection.
#[derive(Default)]
pub(super) struct RestoreRefusals {
    refused: HashMap<String, (String, Instant)>,
    last_logged: Option<Instant>,
    /// Refusals counted since the last logged line.
    skipped: u32,
    /// Set when the server rejects the stream-restore read itself: the extension is absent on this
    /// connection, so every later read gets the same rejection. Cleared with the rest of this struct
    /// on reconnect, which is when a server could have gained the module.
    extension_missing: bool,
}

impl RestoreRefusals {
    /// False once the server reported the stream-restore extension missing on this connection.
    pub(super) fn reads_allowed(&self) -> bool {
        !self.extension_missing
    }

    /// Latches the missing extension for this connection, so later selections skip the read.
    pub(super) fn note_extension_missing(&mut self) {
        self.extension_missing = true;
    }

    /// True while a rewrite of `name` to `target` is inside its cooldown.
    pub(super) fn is_cooling(&self, name: &str, target: &str, now: Instant) -> bool {
        self.refused
            .get(name)
            .is_some_and(|(refused_target, until)| refused_target == target && now < *until)
    }

    /// Records a refused batch and starts the cooldown of each entry in it. Returns `Some(n)` when
    /// the caller should log now, where `n` is the number of refusals skipped since the last line.
    /// Returns `None` when the refusal falls inside the log interval and is only counted.
    pub(super) fn refuse(&mut self, names: &[String], target: &str, now: Instant) -> Option<u32> {
        self.refused.retain(|_, (_, until)| now < *until);
        let until = now + RESTORE_REFUSAL_COOLDOWN;
        for name in names {
            self.refused
                .insert(name.clone(), (target.to_owned(), until));
        }
        let log_due = self
            .last_logged
            .is_none_or(|last| now.duration_since(last) >= RESTORE_REFUSAL_LOG_INTERVAL);
        if !log_due {
            self.skipped = self.skipped.saturating_add(1);
            return None;
        }
        self.last_logged = Some(now);
        Some(std::mem::take(&mut self.skipped))
    }
}

fn report_stream_move(ok: bool) {
    if !ok {
        eprintln!("flamewm-integrations-linux: PulseAudio stream move rejected");
    }
}
