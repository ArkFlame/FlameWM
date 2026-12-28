//! Incremental audio pass: per-object answers patch the cached endpoint and stream lists.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use flamewm_api::system::AudioEndpointSnapshot;
use libpulse_binding as pulse;
use pulse::callbacks::ListResult;
use pulse::context::introspect::Introspector;

use super::{
    Hub, ListCache, ObjectKind, StreamRecord, Touch, abort_pass, end_pass, introspector, lock,
    publish_lists, record_volumes, release_unstarted, sink_endpoint, source_endpoint,
    stream_from_info,
};

/// Answers gathered by one incremental pass.
#[derive(Default)]
struct PatchState {
    /// Answers still outstanding: one per queued object plus the default-names query.
    pending: usize,
    failed: bool,
    defaults: Option<(String, String)>,
    cache: ListCache,
    sinks: Vec<(u32, Option<AudioEndpointSnapshot>)>,
    sources: Vec<(u32, Option<AudioEndpointSnapshot>)>,
    streams: Vec<(u32, Option<StreamRecord>)>,
}

/// Handles of one incremental pass, cloned into each per-object callback.
#[derive(Clone)]
struct PatchRef {
    hub: Hub,
    epoch: u64,
    generation: u64,
    state: Arc<Mutex<PatchState>>,
}

/// One answer to a pass query. `None` inside a variant means the object no longer exists.
enum PatchEntry {
    Sink(u32, Option<AudioEndpointSnapshot>),
    Source(u32, Option<AudioEndpointSnapshot>),
    Stream(u32, Option<StreamRecord>),
    Defaults(String, String),
}

/// Starts one incremental pass: the default names plus one by-index query per touched object.
/// Removals are answered without a query.
pub(super) fn start_patch_pass(
    hub: &Hub,
    epoch: u64,
    cache: ListCache,
    sinks: BTreeMap<u32, Touch>,
    sources: BTreeMap<u32, Touch>,
    streams: BTreeMap<u32, Touch>,
) {
    let generation = lock(&hub.controller).generation();
    if !lock(&hub.controller).request_reconcile(generation) {
        release_unstarted(hub, epoch);
        return;
    }
    let Some(context_slot) = hub.context.upgrade() else {
        abort_pass(hub, epoch, generation);
        return;
    };
    let Some(introspector) = introspector(&context_slot) else {
        abort_pass(hub, epoch, generation);
        return;
    };
    let pending = sinks.len() + sources.len() + streams.len() + 1;
    let pass = PatchRef {
        hub: hub.clone(),
        epoch,
        generation,
        state: Arc::new(Mutex::new(PatchState {
            pending,
            cache,
            ..PatchState::default()
        })),
    };

    let defaults_pass = pass.clone();
    let _operation = introspector.get_server_info(move |server| {
        answer_patch(
            &defaults_pass,
            Some(PatchEntry::Defaults(
                server
                    .default_sink_name
                    .as_deref()
                    .unwrap_or_default()
                    .to_owned(),
                server
                    .default_source_name
                    .as_deref()
                    .unwrap_or_default()
                    .to_owned(),
            )),
        );
    });
    for (index, touch) in sinks {
        match touch {
            Touch::Refresh => query_sink(&introspector, &pass, index),
            Touch::Remove => answer_patch(&pass, Some(PatchEntry::Sink(index, None))),
        }
    }
    for (index, touch) in sources {
        match touch {
            Touch::Refresh => query_source(&introspector, &pass, index),
            Touch::Remove => answer_patch(&pass, Some(PatchEntry::Source(index, None))),
        }
    }
    for (index, touch) in streams {
        match touch {
            Touch::Refresh => query_stream(&introspector, &pass, index),
            Touch::Remove => answer_patch(&pass, Some(PatchEntry::Stream(index, None))),
        }
    }
}

/// Queries one sink by index. The first answer (item, end or error) counts; later ones are ignored.
fn query_sink(introspector: &Introspector, pass: &PatchRef, index: u32) {
    let pass = pass.clone();
    let mut answered = false;
    let _operation = introspector.get_sink_info_by_index(index, move |result| {
        if answered {
            return;
        }
        answered = true;
        let answer = match result {
            ListResult::Item(info) => {
                record_volumes(&pass.hub, ObjectKind::Sink, index, &info.volume);
                Some(PatchEntry::Sink(index, Some(sink_endpoint(info))))
            }
            ListResult::End => Some(PatchEntry::Sink(index, None)),
            ListResult::Error => None,
        };
        answer_patch(&pass, answer);
    });
}

fn query_source(introspector: &Introspector, pass: &PatchRef, index: u32) {
    let pass = pass.clone();
    let mut answered = false;
    let _operation = introspector.get_source_info_by_index(index, move |result| {
        if answered {
            return;
        }
        answered = true;
        let answer = match result {
            ListResult::Item(info) => {
                record_volumes(&pass.hub, ObjectKind::Source, index, &info.volume);
                Some(PatchEntry::Source(index, Some(source_endpoint(info))))
            }
            ListResult::End => Some(PatchEntry::Source(index, None)),
            ListResult::Error => None,
        };
        answer_patch(&pass, answer);
    });
}

fn query_stream(introspector: &Introspector, pass: &PatchRef, index: u32) {
    let pass = pass.clone();
    let mut answered = false;
    let _operation = introspector.get_sink_input_info(index, move |result| {
        if answered {
            return;
        }
        answered = true;
        let answer = match result {
            ListResult::Item(info) => {
                record_volumes(&pass.hub, ObjectKind::Stream, index, &info.volume);
                Some(PatchEntry::Stream(index, Some(stream_from_info(info))))
            }
            ListResult::End => Some(PatchEntry::Stream(index, None)),
            ListResult::Error => None,
        };
        answer_patch(&pass, answer);
    });
}

/// Records one answer. `None` is a failed query. The last answer applies the pass: the cache is
/// patched and published, or the pass is discarded when it failed or the default names moved, since
/// every endpoint's default flag then changes and only a full enumeration can say so.
fn answer_patch(pass: &PatchRef, answer: Option<PatchEntry>) {
    let finished = {
        let mut state = lock(&pass.state);
        match answer {
            Some(PatchEntry::Sink(id, entry)) => state.sinks.push((id, entry)),
            Some(PatchEntry::Source(id, entry)) => state.sources.push((id, entry)),
            Some(PatchEntry::Stream(id, entry)) => state.streams.push((id, entry)),
            Some(PatchEntry::Defaults(sink, source)) => state.defaults = Some((sink, source)),
            None => state.failed = true,
        }
        state.pending = state.pending.saturating_sub(1);
        if state.pending > 0 {
            return;
        }
        (
            state.failed,
            state.defaults.take(),
            std::mem::take(&mut state.cache),
            std::mem::take(&mut state.sinks),
            std::mem::take(&mut state.sources),
            std::mem::take(&mut state.streams),
        )
    };
    let (failed, defaults, mut cache, sinks, sources, streams) = finished;
    let defaults_unchanged = matches!(
        &defaults,
        Some((sink, source))
            if *sink == cache.default_sink_name && *source == cache.default_source_name
    );
    if failed || !defaults_unchanged {
        lock(&pass.hub.controller).reconcile_aborted(pass.generation);
        end_pass(&pass.hub, pass.epoch, None);
        return;
    }
    apply_patch(&mut cache, sinks, sources, streams);
    publish_lists(&pass.hub, pass.generation, &cache);
    end_pass(&pass.hub, pass.epoch, Some(cache));
}

/// Applies one pass's answers to the cached lists. Entries keep index order, and default flags are
/// recomputed from the cached default names.
fn apply_patch(
    cache: &mut ListCache,
    sinks: Vec<(u32, Option<AudioEndpointSnapshot>)>,
    sources: Vec<(u32, Option<AudioEndpointSnapshot>)>,
    streams: Vec<(u32, Option<StreamRecord>)>,
) {
    for (id, entry) in sinks {
        let entry = entry.map(|mut endpoint| {
            endpoint.is_default = endpoint.name == cache.default_sink_name;
            endpoint
        });
        upsert(
            &mut cache.sinks,
            id,
            entry,
            |endpoint: &AudioEndpointSnapshot| endpoint.id,
        );
    }
    for (id, entry) in sources {
        let entry = entry.map(|mut endpoint| {
            endpoint.is_default = endpoint.name == cache.default_source_name;
            endpoint
        });
        upsert(
            &mut cache.sources,
            id,
            entry,
            |endpoint: &AudioEndpointSnapshot| endpoint.id,
        );
    }
    for (id, entry) in streams {
        upsert(&mut cache.streams, id, entry, |stream: &StreamRecord| {
            stream.data.id
        });
    }
}

/// Inserts, replaces or removes the entry with `id` in a list kept sorted by `key`.
pub(super) fn upsert<T>(list: &mut Vec<T>, id: u32, entry: Option<T>, key: impl Fn(&T) -> u32) {
    match (list.binary_search_by_key(&id, key), entry) {
        (Ok(position), Some(item)) => list[position] = item,
        (Ok(position), None) => {
            list.remove(position);
        }
        (Err(position), Some(item)) => list.insert(position, item),
        (Err(_), None) => {}
    }
}
