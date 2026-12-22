//! Coalesced Steam identity lookup outside the Pulse mainloop.
//!
//! Pulse publishes raw state immediately. One worker resolves missing identities and
//! republishes only for streams still present in the latest controller generation.
use std::collections::BTreeMap;
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use flamewm_api::system::{AudioSnapshot, AudioStreamSnapshot};
use flamewm_integrations_core::pulse::PulseController;

type Callback = Arc<Mutex<Box<dyn FnMut(AudioSnapshot) + Send>>>;
const MAX_LOOKUPS: usize = 128;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Identity fields exclude volume and mute so slider changes reuse a lookup.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Key {
    generation: u64,
    server_generation: u64,
    stream_id: u32,
    pid: i32,
    app_name: Option<String>,
    app_id: Option<String>,
    icon_name: Option<String>,
}

#[derive(Default)]
struct State {
    closed: bool,
    epoch: u64,
    latest: Option<AudioSnapshot>,
    keys: BTreeMap<Key, usize>,
    resolved: BTreeMap<Key, AudioStreamSnapshot>,
}

impl State {
    fn update(&mut self, snapshot: AudioSnapshot, pids: BTreeMap<u32, i32>) {
        let keys = snapshot
            .streams
            .iter()
            .enumerate()
            .filter_map(|(index, stream)| {
                let binary = stream.process_binary.as_deref()?.rsplit('/').next()?;
                if binary != "hl_linux" {
                    return None;
                }
                let pid = *pids.get(&stream.id)?;
                (pid > 1).then(|| {
                    (
                        Key {
                            generation: snapshot.generation,
                            server_generation: snapshot.server_generation,
                            stream_id: stream.id,
                            pid,
                            app_name: stream.app_name.clone(),
                            app_id: stream.app_id.clone(),
                            icon_name: stream.icon_name.clone(),
                        },
                        index,
                    )
                })
            })
            .take(MAX_LOOKUPS)
            .collect::<BTreeMap<_, _>>();
        if !self.keys.keys().eq(keys.keys()) {
            self.epoch = self.epoch.wrapping_add(1);
        }
        self.resolved.retain(|key, _| keys.contains_key(key));
        self.keys = keys;
        self.latest = Some(snapshot);
    }

    fn next_job(&self) -> Option<(Key, AudioStreamSnapshot, u64)> {
        if self.closed {
            return None;
        }
        let latest = self.latest.as_ref()?;
        self.keys.iter().find_map(|(key, index)| {
            (!self.resolved.contains_key(key))
                .then(|| (key.clone(), latest.streams[*index].clone(), self.epoch))
        })
    }

    fn complete(&mut self, key: Key, stream: AudioStreamSnapshot, epoch: u64) -> bool {
        if self.closed || self.epoch != epoch || !self.keys.contains_key(&key) {
            return false;
        }
        // Cache misses too, until the stream disappears or its identity changes.
        self.resolved.insert(key, stream);
        true
    }

    fn project(&self, mut snapshot: AudioSnapshot) -> AudioSnapshot {
        let Some(latest) = &self.latest else {
            return snapshot;
        };
        if (
            snapshot.generation,
            snapshot.server_generation,
            snapshot.revision,
        ) != (latest.generation, latest.server_generation, latest.revision)
        {
            return snapshot;
        }
        for (key, index) in &self.keys {
            if let Some(resolved) = self.resolved.get(key)
                && let Some(stream) = snapshot.streams.get_mut(*index)
                && stream.id == key.stream_id
            {
                stream.app_name.clone_from(&resolved.app_name);
                stream.app_id.clone_from(&resolved.app_id);
                stream.icon_name.clone_from(&resolved.icon_name);
            }
        }
        snapshot
    }
}

/// A single bounded worker. The Pulse thread never waits for filesystem work.
pub(crate) struct Publisher {
    state: Arc<Mutex<State>>,
    wake: SyncSender<()>,
    callback: Callback,
}

impl Publisher {
    pub(crate) fn start(
        callback: Callback,
        controller: Arc<Mutex<PulseController>>,
    ) -> Option<Self> {
        let state = Arc::new(Mutex::new(State::default()));
        let (wake, receiver) = mpsc::sync_channel(1);
        let worker_state = Arc::clone(&state);
        let worker_callback = Arc::clone(&callback);
        std::thread::Builder::new()
            .name("flamewm-steam-audio".to_owned())
            .spawn(move || work(receiver, worker_state, worker_callback, controller))
            .ok()?;
        Some(Self {
            state,
            wake,
            callback,
        })
    }

    pub(crate) fn publish(&self, snapshot: AudioSnapshot, pids: BTreeMap<u32, i32>) {
        // Serialize publications before taking state. Callbacks can themselves read
        // snapshots or wake a waiter which is reading one.
        let mut callback = lock(&self.callback);
        let mut state = lock(&self.state);
        if state.closed {
            return;
        }
        state.update(snapshot.clone(), pids);
        let projected = state.project(snapshot);
        if state.next_job().is_some() {
            match self.wake.try_send(()) {
                Ok(()) | Err(TrySendError::Full(())) | Err(TrySendError::Disconnected(())) => {}
            }
        }
        drop(state);
        callback(projected);
    }

    pub(crate) fn project(&self, snapshot: AudioSnapshot) -> AudioSnapshot {
        lock(&self.state).project(snapshot)
    }

    /// A filesystem read may be stuck on a mounted library. Never join the worker
    /// on teardown. Closing the state prevents any later callback or publication.
    pub(crate) fn close(&self) {
        let _callback = lock(&self.callback);
        lock(&self.state).closed = true;
        let _ = self.wake.try_send(());
    }
}

fn work(
    wake: Receiver<()>,
    state: Arc<Mutex<State>>,
    callback: Callback,
    controller: Arc<Mutex<PulseController>>,
) {
    while wake.recv().is_ok() {
        loop {
            let job = {
                let state = lock(&state);
                if state.closed {
                    return;
                }
                state.next_job()
            };
            let Some((key, mut stream, epoch)) = job else {
                break;
            };
            // All process and Steam library IO occurs without Pulse or state locks.
            crate::steam_audio::enrich_legacy_stream(&mut stream, Some(key.pid.to_string()));
            let mut callback = lock(&callback);
            let mut state = lock(&state);
            if state.closed {
                return;
            }
            if !state.complete(key, stream, epoch) {
                continue;
            }
            let projected = if let Some(latest) = state.latest.as_ref() {
                let current = lock(&controller).snapshot();
                if (
                    current.generation,
                    current.server_generation,
                    current.revision,
                ) == (latest.generation, latest.server_generation, latest.revision)
                {
                    Some(state.project(latest.clone()))
                } else {
                    None
                }
            } else {
                None
            };
            drop(state);
            if let Some(projected) = projected {
                callback(projected);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(revision: u64, id: u32) -> AudioSnapshot {
        AudioSnapshot {
            generation: 2,
            server_generation: 1,
            revision,
            streams: vec![AudioStreamSnapshot {
                id,
                process_binary: Some("hl_linux".to_owned()),
                ..AudioStreamSnapshot::default()
            }],
            ..AudioSnapshot::default()
        }
    }

    #[test]
    fn stale_results_cannot_replace_a_new_stream_or_a_closed_session() {
        let mut state = State::default();
        state.update(snapshot(1, 7), BTreeMap::from([(7, 123)]));
        let (old, mut result, epoch) = state.next_job().unwrap();
        result.app_name = Some("Half-Life".to_owned());
        state.update(snapshot(2, 8), BTreeMap::from([(8, 124)]));
        assert!(!state.complete(old.clone(), result.clone(), epoch));
        state.update(snapshot(3, 7), BTreeMap::from([(7, 123)]));
        assert!(
            !state.complete(old, result, epoch),
            "reused IDs must not accept stale results"
        );
        let (key, stream, epoch) = state.next_job().unwrap();
        state.closed = true;
        assert!(!state.complete(key, stream, epoch));
    }

    #[test]
    fn cached_identity_preserves_newer_volume_and_rejects_old_revisions() {
        let mut state = State::default();
        state.update(snapshot(1, 7), BTreeMap::from([(7, 123)]));
        let (key, mut result, epoch) = state.next_job().unwrap();
        result.app_name = Some("Half-Life".to_owned());
        assert!(state.complete(key, result, epoch));
        let mut newer = snapshot(2, 7);
        newer.streams[0].volume_percent = 75;
        state.update(newer.clone(), BTreeMap::from([(7, 123)]));
        let projected = state.project(newer);
        assert_eq!(projected.streams[0].app_name.as_deref(), Some("Half-Life"));
        assert_eq!(projected.streams[0].volume_percent, 75);
        assert!(state.project(snapshot(1, 7)).streams[0].app_name.is_none());
        assert!(state.next_job().is_none());
    }
}
