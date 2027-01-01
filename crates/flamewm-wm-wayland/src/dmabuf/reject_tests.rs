//! A buffer the compositor cannot or will not import must never disconnect a `create_immed`
//! client. `XWayland` uses `create_immed`; losing it ends the session.

use std::fs::OpenOptions;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::sync::Arc;

use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::backend::allocator::{Format, Fourcc, Modifier};
use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
use smithay::reexports::wayland_server::{Display, DisplayHandle};
use smithay::wayland::buffer::BufferHandler;
use smithay::wayland::dmabuf::{DmabufGlobal, DmabufHandler, DmabufState, ImportNotifier};
use wayland_client::protocol::{wl_buffer, wl_registry};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, delegate_noop};
use wayland_protocols::wp::linux_dmabuf::zv1::client::{
    zwp_linux_buffer_params_v1 as params, zwp_linux_dmabuf_v1 as linux_dmabuf,
};

struct Server {
    dmabuf: DmabufState,
    answer: fn(ImportNotifier),
    imports: usize,
}

impl BufferHandler for Server {
    fn buffer_destroyed(&mut self, _buffer: &WlBuffer) {}
}

impl DmabufHandler for Server {
    fn dmabuf_state(&mut self) -> &mut DmabufState {
        &mut self.dmabuf
    }

    fn dmabuf_imported(&mut self, _: &DmabufGlobal, _: Dmabuf, notifier: ImportNotifier) {
        self.imports += 1;
        (self.answer)(notifier);
    }
}

smithay::delegate_dmabuf!(Server);

#[derive(Default)]
struct Client {
    global: Option<u32>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for Client {
    fn event(
        state: &mut Self,
        _: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        &(): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name, interface, ..
        } = event
            && interface == "zwp_linux_dmabuf_v1"
        {
            state.global = Some(name);
        }
    }
}

delegate_noop!(Client: ignore linux_dmabuf::ZwpLinuxDmabufV1);
delegate_noop!(Client: ignore params::ZwpLinuxBufferParamsV1);
delegate_noop!(Client: ignore wl_buffer::WlBuffer);

fn pump(
    display: &mut Display<Server>,
    server: &mut Server,
    conn: &Connection,
    queue: &mut EventQueue<Client>,
    client: &mut Client,
) -> bool {
    for _ in 0..4 {
        let _ = conn.flush();
        display.dispatch_clients(server).expect("dispatch");
        display.flush_clients().expect("flush");
        if let Some(guard) = conn.prepare_read() {
            let _ = guard.read();
        }
        if queue.dispatch_pending(client).is_err() {
            return false;
        }
    }
    conn.protocol_error().is_none()
}

/// Sends one 4x4 `create_immed` and reports whether the client is still connected.
fn survives(answer: fn(ImportNotifier)) -> bool {
    let mut display: Display<Server> = Display::new().expect("display");
    let mut handle: DisplayHandle = display.handle();
    let mut dmabuf = DmabufState::new();
    let _global = dmabuf.create_global::<Server>(
        &handle,
        [Format {
            code: Fourcc::Argb8888,
            modifier: Modifier::Linear,
        }],
    );
    let mut server = Server {
        dmabuf,
        answer,
        imports: 0,
    };
    let (ours, theirs) = UnixStream::pair().expect("socket pair");
    handle.insert_client(theirs, Arc::new(())).expect("client");
    let conn = Connection::from_socket(ours).expect("connection");
    let mut queue: EventQueue<Client> = conn.new_event_queue();
    let qh = queue.handle();
    let mut client = Client::default();
    let registry = conn.display().get_registry(&qh, ());
    assert!(pump(
        &mut display,
        &mut server,
        &conn,
        &mut queue,
        &mut client
    ));

    let name = client.global.expect("dmabuf global");
    let factory: linux_dmabuf::ZwpLinuxDmabufV1 = registry.bind(name, 3, &qh, ());
    let path = std::env::temp_dir().join(format!("flamewm-immed-{}", std::process::id()));
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .expect("plane file");
    file.set_len(64).expect("plane size");
    let request = factory.create_params(&qh, ());
    let linear = u64::from(Modifier::Linear);
    request.add(file.as_fd(), 0, 0, 16, (linear >> 32) as u32, linear as u32);
    let _buffer = request.create_immed(
        4,
        4,
        Fourcc::Argb8888 as u32,
        params::Flags::empty(),
        &qh,
        (),
    );
    let alive = pump(&mut display, &mut server, &conn, &mut queue, &mut client);
    let _ = std::fs::remove_file(&path);
    assert_eq!(server.imports, 1, "the import reached the handler");
    alive
}

#[test]
fn plain_failure_is_fatal_for_create_immed() {
    assert!(!survives(ImportNotifier::failed));
}

#[test]
fn an_untested_or_refused_import_keeps_the_client() {
    assert!(survives(super::accept_untested::<Server>));
    assert!(survives(super::reject_import::<Server>));
}
