//! Commit gate for explicit-sync acquire points.
//!
//! Smithay applies a commit from `Transaction::apply`, after `apply_state` and before
//! `CompositorHandler::commit`. A blocker added from `commit` therefore lands in the surface's
//! now-empty pending transaction and gates the NEXT commit. The blocker has to be attached from a
//! pre-commit hook, which runs while the commit's own transaction is still open.
//!
//! Latest-wins: when a lone surface (no parent, no children) commits a new buffer, every older
//! commit of that surface that is still blocked is superseded. A superseded blocker reports
//! `Cancelled`, so smithay drops its transaction from the queue. Its state is not lost: smithay
//! keeps it in the surface cache, and the next applied commit merges it in order. Damage and frame
//! callbacks are extended, the superseded buffer is released by the merge, and the superseded
//! release point is signalled by the merge when the newer commit applies. Only a commit that
//! carries a new buffer supersedes, because otherwise the older buffer would survive the merge and
//! be displayed without waiting on its own acquire point.

// The gate is attached only by the DRM syncobj pre-commit hook (`drm/sync.rs`); the test harness
// drives the same `pre_commit` core. Without either, nothing in this module is reachable.
#![cfg(any(feature = "drm", test))]

use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::wayland::compositor::{
    Blocker, BlockerState, BufferAssignment, SurfaceAttributes, add_blocker, get_children,
    get_parent, with_states,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

/// The blocker of one gated commit. `superseded` cancels it when a newer buffer replaces the
/// commit before it applied. `released` is the failure-path override for a source that could not
/// be armed, so the commit applies with implicit sync instead of freezing in `Pending`.
pub(crate) struct GatedBlocker {
    inner: Box<dyn Blocker + Send>,
    released: Arc<AtomicBool>,
    superseded: Arc<AtomicBool>,
}

impl Blocker for GatedBlocker {
    fn state(&self) -> BlockerState {
        gated_state(
            self.superseded.load(Ordering::SeqCst),
            self.released.load(Ordering::SeqCst),
            self.inner.state(),
        )
    }
}

/// Cancelled wins over everything: a superseded commit's content is merged into a newer commit
/// and must never apply on its own.
pub(crate) fn gated_state(superseded: bool, released: bool, inner: BlockerState) -> BlockerState {
    if superseded {
        BlockerState::Cancelled
    } else if released {
        BlockerState::Released
    } else {
        inner
    }
}

/// Blocked commits of one surface that may still sit in the transaction queue.
#[derive(Default)]
struct OutstandingBlockers(Mutex<Vec<Weak<AtomicBool>>>);

impl OutstandingBlockers {
    /// A poisoned list still holds valid weak flags, so the lock is recovered instead of unwrapped.
    fn list(&self) -> MutexGuard<'_, Vec<Weak<AtomicBool>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A surface whose transaction holds only its own state. A subsurface or a surface with children
/// can carry state in another surface's transaction, and cancelling that would strand the other
/// surface's frame callbacks until its next commit.
fn is_lone_surface(surface: &WlSurface) -> bool {
    get_parent(surface).is_none() && get_children(surface).is_empty()
}

fn pending_has_new_buffer(surface: &WlSurface) -> bool {
    with_states(surface, |states| {
        let mut attrs = states.cached_state.get::<SurfaceAttributes>();
        matches!(attrs.pending().buffer, Some(BufferAssignment::NewBuffer(_)))
    })
}

fn supersede_outstanding(surface: &WlSurface) {
    with_states(surface, |states| {
        if let Some(outstanding) = states.data_map.get::<OutstandingBlockers>() {
            let mut list = outstanding.list();
            for flag in list.drain(..).filter_map(|flag| flag.upgrade()) {
                flag.store(true, Ordering::SeqCst);
            }
        }
    });
}

fn track_outstanding(surface: &WlSurface, superseded: &Arc<AtomicBool>) {
    with_states(surface, |states| {
        states
            .data_map
            .insert_if_missing(OutstandingBlockers::default);
        if let Some(outstanding) = states.data_map.get::<OutstandingBlockers>() {
            let mut list = outstanding.list();
            list.retain(|flag| flag.strong_count() > 0);
            list.push(Arc::downgrade(superseded));
        }
    });
}

/// Pre-commit core shared by the DRM hook and the test harness. It runs while the commit's own
/// transaction is still open, so a blocker added here gates this commit. `explicit` says the
/// pending commit carries explicit-sync points. Only then may it supersede: smithay signals the
/// superseded commit's release point when the newer explicit commit merges, and an implicit commit
/// would leave that point unsignalled. `make` builds the blocker for the pending acquire point. It
/// receives the `released` override the blocker must honour and returns `None` when the commit
/// needs no gate, for example because its acquire point has already signalled.
pub(crate) fn pre_commit<F>(surface: &WlSurface, explicit: bool, make: F)
where
    F: FnOnce(&Arc<AtomicBool>) -> Option<Box<dyn Blocker + Send>>,
{
    // Implicit commits (the common case) never reach the tree lookups.
    let lone = explicit && is_lone_surface(surface);
    if lone && pending_has_new_buffer(surface) {
        supersede_outstanding(surface);
    }
    let released = Arc::new(AtomicBool::new(false));
    let Some(inner) = make(&released) else {
        return;
    };
    let superseded = Arc::new(AtomicBool::new(false));
    add_blocker(
        surface,
        GatedBlocker {
            inner,
            released,
            superseded: Arc::clone(&superseded),
        },
    );
    if lone {
        track_outstanding(surface, &superseded);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use smithay::delegate_compositor;
    use smithay::delegate_shm;
    use smithay::reexports::wayland_server::backend::{ClientData, ClientId, DisconnectReason};
    use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
    use smithay::reexports::wayland_server::{Client, Display, Resource};
    use smithay::wayland::buffer::BufferHandler;
    use smithay::wayland::compositor::{
        Barrier, CompositorClientState, CompositorHandler, CompositorState, add_pre_commit_hook,
    };
    use smithay::wayland::shm::{ShmHandler, ShmState};
    use std::collections::VecDeque;
    use std::fs::OpenOptions;
    use std::os::fd::AsFd;
    use std::os::unix::net::UnixStream;
    use wayland_client::protocol::{
        wl_buffer as client_buffer, wl_callback, wl_compositor as client_compositor, wl_registry,
        wl_shm as client_shm, wl_shm_pool, wl_surface as client_surface,
    };
    use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, delegate_noop};

    #[test]
    fn a_superseded_gate_stays_cancelled_even_when_released() {
        assert_eq!(
            gated_state(true, true, BlockerState::Released),
            BlockerState::Cancelled
        );
        assert_eq!(
            gated_state(true, false, BlockerState::Pending),
            BlockerState::Cancelled
        );
    }

    #[test]
    fn an_unsuperseded_gate_follows_the_rescue_flag_then_the_inner_blocker() {
        assert_eq!(
            gated_state(false, false, BlockerState::Pending),
            BlockerState::Pending
        );
        assert_eq!(
            gated_state(false, true, BlockerState::Pending),
            BlockerState::Released
        );
        assert_eq!(
            gated_state(false, false, BlockerState::Released),
            BlockerState::Released
        );
    }

    /// Server state for the harness. Each gated commit takes the next barrier from `gates`, in
    /// commit order. Commits with no entry left are ungated. `applied` records every commit that
    /// smithay applied to `current`.
    struct TestState {
        compositor: CompositorState,
        shm: ShmState,
        gates: VecDeque<Barrier>,
        applied: Vec<Applied>,
    }

    #[derive(Debug, PartialEq, Eq)]
    struct Applied {
        buffer: Option<u32>,
        damage: usize,
        callbacks: usize,
    }

    impl CompositorHandler for TestState {
        fn compositor_state(&mut self) -> &mut CompositorState {
            &mut self.compositor
        }

        fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
            &client.get_data::<TestClientData>().unwrap().compositor
        }

        fn new_surface(&mut self, surface: &WlSurface) {
            add_pre_commit_hook::<TestState, _>(surface, |state, _dh, surface| {
                // A commit with a barrier stands in for one with an acquire point.
                let explicit = !state.gates.is_empty();
                pre_commit(surface, explicit, |_| {
                    state
                        .gates
                        .pop_front()
                        .map(|barrier| -> Box<dyn Blocker + Send> { Box::new(barrier) })
                });
            });
        }

        fn commit(&mut self, surface: &WlSurface) {
            let applied = with_states(surface, |states| {
                let mut attrs = states.cached_state.get::<SurfaceAttributes>();
                let current = attrs.current();
                let buffer = match &current.buffer {
                    Some(BufferAssignment::NewBuffer(buffer)) => Some(buffer.id().protocol_id()),
                    _ => None,
                };
                let damage = current.damage.len();
                current.damage.clear();
                let callbacks = std::mem::take(&mut current.frame_callbacks);
                let count = callbacks.len();
                for callback in callbacks {
                    callback.done(0);
                }
                Applied {
                    buffer,
                    damage,
                    callbacks: count,
                }
            });
            self.applied.push(applied);
        }
    }

    impl ShmHandler for TestState {
        fn shm_state(&self) -> &ShmState {
            &self.shm
        }
    }

    impl BufferHandler for TestState {
        fn buffer_destroyed(&mut self, _buffer: &WlBuffer) {}
    }

    delegate_compositor!(TestState);
    delegate_shm!(TestState);

    #[derive(Default)]
    struct TestClientData {
        compositor: CompositorClientState,
    }

    impl ClientData for TestClientData {
        fn initialized(&self, _client_id: ClientId) {}
        fn disconnected(&self, _client_id: ClientId, _reason: DisconnectReason) {}
    }

    /// Client side: records the events the harness asserts on.
    #[derive(Default)]
    struct ClientSide {
        globals: Vec<(u32, String, u32)>,
        callbacks_done: Vec<u32>,
        buffers_released: Vec<u32>,
    }

    impl Dispatch<wl_registry::WlRegistry, ()> for ClientSide {
        fn event(
            state: &mut Self,
            _: &wl_registry::WlRegistry,
            event: wl_registry::Event,
            &(): &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if let wl_registry::Event::Global {
                name,
                interface,
                version,
            } = event
            {
                state.globals.push((name, interface, version));
            }
        }
    }

    impl Dispatch<wl_callback::WlCallback, u32> for ClientSide {
        fn event(
            state: &mut Self,
            _: &wl_callback::WlCallback,
            event: wl_callback::Event,
            tag: &u32,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if let wl_callback::Event::Done { .. } = event {
                state.callbacks_done.push(*tag);
            }
        }
    }

    impl Dispatch<client_buffer::WlBuffer, u32> for ClientSide {
        fn event(
            state: &mut Self,
            _: &client_buffer::WlBuffer,
            event: client_buffer::Event,
            tag: &u32,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if let client_buffer::Event::Release = event {
                state.buffers_released.push(*tag);
            }
        }
    }

    delegate_noop!(ClientSide: ignore client_compositor::WlCompositor);
    delegate_noop!(ClientSide: ignore client_surface::WlSurface);
    delegate_noop!(ClientSide: ignore client_shm::WlShm);
    delegate_noop!(ClientSide: ignore wl_shm_pool::WlShmPool);

    /// Shared pool size: four 4x4 ARGB8888 buffers at offset 0 all fit in it.
    const POOL_BYTES: u64 = 4 * 4 * 4;

    /// Runs both ends of the socket until quiet. Single-threaded, so the server and client take
    /// turns: the client flushes, the server dispatches and replies, the client reads the replies.
    fn pump_once(
        display: &mut Display<TestState>,
        state: &mut TestState,
        conn: &Connection,
        queue: &mut EventQueue<ClientSide>,
        client: &mut ClientSide,
    ) {
        for _ in 0..4 {
            let _ = conn.flush();
            let _ = display.dispatch_clients(state);
            let _ = display.flush_clients();
            if let Some(guard) = conn.prepare_read() {
                let _ = guard.read();
            }
            queue.dispatch_pending(client).unwrap();
        }
    }

    struct Harness {
        display: Display<TestState>,
        state: TestState,
        server_client: Client,
        conn: Connection,
        queue: EventQueue<ClientSide>,
        client: ClientSide,
        qh: QueueHandle<ClientSide>,
        surface: client_surface::WlSurface,
        pool: wl_shm_pool::WlShmPool,
    }

    impl Harness {
        fn new(name: &str) -> Self {
            let mut display = Display::<TestState>::new().unwrap();
            let mut dh = display.handle();
            let mut state = TestState {
                compositor: CompositorState::new::<TestState>(&dh),
                shm: ShmState::new::<TestState>(&dh, vec![]),
                gates: VecDeque::new(),
                applied: Vec::new(),
            };

            let (server_sock, client_sock) = UnixStream::pair().unwrap();
            server_sock.set_nonblocking(true).unwrap();
            client_sock.set_nonblocking(true).unwrap();
            let server_client = dh
                .insert_client(server_sock, Arc::new(TestClientData::default()))
                .unwrap();

            let conn = Connection::from_socket(client_sock).unwrap();
            let mut queue = conn.new_event_queue::<ClientSide>();
            let qh = queue.handle();
            let mut client = ClientSide::default();
            let registry = conn.display().get_registry(&qh, ());
            for _ in 0..2 {
                pump_once(&mut display, &mut state, &conn, &mut queue, &mut client);
            }

            let find = |interface: &str| -> (u32, u32) {
                let (name, _, version) = client
                    .globals
                    .iter()
                    .find(|(_, iface, _)| iface.as_str() == interface)
                    .unwrap_or_else(|| panic!("global {interface} not advertised"));
                (*name, *version)
            };
            let (compositor_name, compositor_version) = find("wl_compositor");
            let (shm_name, shm_version) = find("wl_shm");
            let compositor: client_compositor::WlCompositor =
                registry.bind(compositor_name, compositor_version.min(6), &qh, ());
            let shm: client_shm::WlShm = registry.bind(shm_name, shm_version.min(1), &qh, ());

            // The pool fd is passed over the socket, so the path can go as soon as it is open.
            let path = std::env::temp_dir()
                .join(format!("flamewm-commit-gate-{name}-{}", std::process::id()));
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .open(&path)
                .unwrap();
            let _ = std::fs::remove_file(&path);
            file.set_len(POOL_BYTES).unwrap();
            let pool = shm.create_pool(file.as_fd(), POOL_BYTES as i32, &qh, ());
            let surface = compositor.create_surface(&qh, ());

            let mut harness = Harness {
                display,
                state,
                server_client,
                conn,
                queue,
                client,
                qh,
                surface,
                pool,
            };
            harness.pump();
            harness
        }

        fn pump(&mut self) {
            pump_once(
                &mut self.display,
                &mut self.state,
                &self.conn,
                &mut self.queue,
                &mut self.client,
            );
        }

        /// Client commit: a new 4x4 buffer tagged `buffer_tag`, one damage rect, one frame
        /// callback tagged `callback_tag`. Returns the buffer's protocol id.
        fn commit_buffer(&mut self, buffer_tag: u32, callback_tag: u32) -> u32 {
            let buffer = self.pool.create_buffer(
                0,
                4,
                4,
                16,
                client_shm::Format::Argb8888,
                &self.qh,
                buffer_tag,
            );
            let id = buffer.id().protocol_id();
            self.surface.attach(Some(&buffer), 0, 0);
            self.surface.damage(0, 0, 4, 4);
            self.surface.frame(&self.qh, callback_tag);
            self.surface.commit();
            self.pump();
            id
        }

        /// Client commit with no buffer: one damage rect and a frame callback.
        fn commit_damage_only(&mut self, callback_tag: u32) {
            self.surface.damage(1, 1, 2, 2);
            self.surface.frame(&self.qh, callback_tag);
            self.surface.commit();
            self.pump();
        }

        /// What a blocker source does when its fence fires: signal the barrier, then let smithay
        /// re-run the transaction queue for this client.
        fn release(&mut self, barrier: &Barrier) {
            barrier.signal();
            let dh = self.display.handle();
            let client_state = <TestState as CompositorHandler>::client_compositor_state(
                &self.state,
                &self.server_client,
            );
            client_state.blocker_cleared(&mut self.state, &dh);
            self.pump();
        }
    }

    /// A blocked commit superseded by a newer buffer never applies. The newer commit applies
    /// once, carrying the damage and frame callbacks of both commits and its own buffer. The older
    /// buffer is released without ever being shown.
    #[test]
    fn a_superseded_blocked_commit_merges_into_the_newer_one() {
        let mut h = Harness::new("supersede");
        let first = Barrier::new(false);
        let second = Barrier::new(false);

        h.state.gates.push_back(first.clone());
        h.commit_buffer(1, 10);
        h.state.gates.push_back(second.clone());
        let newer_buffer = h.commit_buffer(2, 11);
        assert!(h.state.applied.is_empty(), "nothing applies while gated");

        h.release(&second);
        assert_eq!(
            h.state.applied,
            vec![Applied {
                buffer: Some(newer_buffer),
                damage: 2,
                callbacks: 2,
            }],
            "the newer commit applies once, with both commits' damage and callbacks"
        );
        assert_eq!(h.client.callbacks_done, vec![10, 11]);
        assert_eq!(
            h.client.buffers_released,
            vec![1],
            "only the superseded buffer is released"
        );

        h.release(&first);
        assert_eq!(
            h.state.applied.len(),
            1,
            "the superseded commit never applies on its own"
        );
    }

    /// A damage-only commit after a gated one has no buffer, so nothing is superseded. It queues
    /// behind the gated commit and applies after it, in order.
    #[test]
    fn a_commit_without_a_new_buffer_queues_behind_the_gated_one() {
        let mut h = Harness::new("queue");
        let first = Barrier::new(false);

        h.state.gates.push_back(first.clone());
        h.commit_buffer(1, 20);
        h.commit_damage_only(21);
        assert!(h.state.applied.is_empty(), "both wait behind the gate");

        h.release(&first);
        assert_eq!(h.state.applied.len(), 2, "both apply after the gate");
        assert_eq!(h.state.applied[0].callbacks, 1);
        assert_eq!(h.state.applied[1].callbacks, 1);
        assert_eq!(h.client.callbacks_done, vec![20, 21]);
        assert!(
            h.client.buffers_released.is_empty(),
            "the gated buffer is still applied"
        );
    }
}
