use std::os::fd::AsFd;
use std::os::unix::net::{UnixListener, UnixStream};

use flamewm_wm_wayland::protocols::security_context::{
    PRIVILEGED_INTERFACES, SECURITY_CONTEXT_MANAGER_INTERFACE,
};
use wayland_client::globals::{GlobalList, GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_registry::{Event, WlRegistry};
use wayland_client::{Connection, Dispatch, QueueHandle, delegate_noop};
use wayland_protocols::wp::security_context::v1::client::{
    wp_security_context_manager_v1::WpSecurityContextManagerV1,
    wp_security_context_v1::WpSecurityContextV1,
};

const VISIBLE_BUT_REFUSED: &str = "zwp_keyboard_shortcuts_inhibit_manager_v1";

struct State;

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        _state: &mut Self,
        _proxy: &WlRegistry,
        _event: Event,
        _data: &GlobalListContents,
        _conn: &Connection,
        _qhandle: &QueueHandle<Self>,
    ) {
    }
}

delegate_noop!(State: WpSecurityContextManagerV1);
delegate_noop!(State: WpSecurityContextV1);

fn privileged(globals: &GlobalList) -> Vec<String> {
    let names = globals.contents().clone_list();
    names
        .into_iter()
        .map(|global| global.interface)
        .filter(|name| {
            name == SECURITY_CONTEXT_MANAGER_INTERFACE
                || PRIVILEGED_INTERFACES.contains(&name.as_str())
        })
        .collect()
}

fn main() {
    let connection = Connection::connect_to_env().expect("connect to WAYLAND_DISPLAY");
    let (globals, mut queue) = registry_queue_init::<State>(&connection).expect("registry");
    println!("unsandboxed: {}", privileged(&globals).join(" "));

    let manager: WpSecurityContextManagerV1 = globals
        .bind(&queue.handle(), 1..=1, ())
        .expect("compositor offers wp_security_context_manager_v1");
    let path = std::env::temp_dir().join(format!("flamewm-sandbox-{}", std::process::id()));
    let listener = UnixListener::bind(&path).expect("bind the sandbox socket");
    let (_alive, closed) = UnixStream::pair().expect("close fd");
    let context = manager.create_listener(listener.as_fd(), closed.as_fd(), &queue.handle(), ());
    context.set_sandbox_engine("org.flatpak".to_owned());
    context.set_app_id("org.example.Probe".to_owned());
    context.set_instance_id("probe".to_owned());
    context.commit();
    queue.roundtrip(&mut State).expect("commit the context");

    let stream = UnixStream::connect(&path).expect("connect through the sandbox socket");
    let _ = std::fs::remove_file(&path);
    let sandbox = Connection::from_socket(stream).expect("sandboxed connection");
    let (globals, _queue) = registry_queue_init::<State>(&sandbox).expect("sandboxed registry");
    let seen = privileged(&globals);
    println!("sandboxed: {}", seen.join(" "));
    let leaked: Vec<_> = seen
        .iter()
        .filter(|name| *name != VISIBLE_BUT_REFUSED)
        .collect();
    if !leaked.is_empty() {
        eprintln!("LEAKED {leaked:?}");
        std::process::exit(1);
    }
    println!("OK");
}
