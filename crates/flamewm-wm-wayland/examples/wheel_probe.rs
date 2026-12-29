//! Wheel probe for the `FlameWM` Wayland compositor (#538: wheel over an unfocused window).
//!
//! Two roles, picked by `FLAMEWM_WHEEL_MODE`:
//!
//! - `window` (default): maps one shm toplevel titled `FLAMEWM_WHEEL_NAME` (default `probe`) and
//!   prints one line per `wl_pointer` enter, leave and axis event it receives: `enter NAME`,
//!   `leave NAME`, `axis NAME <axis> <value>`. It stays mapped for `FLAMEWM_WHEEL_HOLD_MS`
//!   (default 20000).
//! - `scroll`: a zwlr virtual pointer moves to `FLAMEWM_WHEEL_POINT=x,y` (absolute, in the
//!   `FLAMEWM_WHEEL_EXTENT=WxH` space, default `1280x800`), then sends one vertical wheel notch
//!   (`FLAMEWM_WHEEL_VALUE`, default 15) followed by a frame. It prints `scrolled x y value`.
//!
//! Set `FLAMEWM_WHEEL_PROTOCOL=1` on the window to log pointer frame boundaries, axis
//! metadata and timestamps as well. `FLAMEWM_WHEEL_SEAT_VERSION` selects the maximum seat
//! version (default 5); use 8 or newer to observe `axis_value120` instead of `axis_discrete`.
//!
//! Output is one line per event, so a run is checked with text matching.

use std::fs::OpenOptions;
use std::io::Write;
use std::os::fd::AsFd;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_pointer, wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_surface,
};
use wayland_client::{Connection, Dispatch, QueueHandle, WEnum};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};
use wayland_protocols_wlr::virtual_pointer::v1::client::{
    zwlr_virtual_pointer_manager_v1, zwlr_virtual_pointer_v1,
};

fn env_or<T: std::str::FromStr>(key: &str, default: T) -> T {
    std::env::var(key)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

fn env_pair(key: &str, default: (u32, u32)) -> (u32, u32) {
    std::env::var(key)
        .ok()
        .and_then(|raw| {
            let (a, b) = raw.split_once(['x', ','])?;
            Some((a.parse().ok()?, b.parse().ok()?))
        })
        .unwrap_or(default)
}

#[derive(Default)]
struct App {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    seat: Option<wl_seat::WlSeat>,
    pointer: Option<wl_pointer::WlPointer>,
    vp_manager: Option<zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1>,
    pending_serial: Option<u32>,
    name: String,
}

impl Dispatch<wl_registry::WlRegistry, ()> for App {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "wl_compositor" => {
                    state.compositor = Some(registry.bind(name, version.min(4), qh, ()));
                }
                "wl_shm" => state.shm = Some(registry.bind(name, 1, qh, ())),
                "xdg_wm_base" => state.wm_base = Some(registry.bind(name, 1, qh, ())),
                "wl_seat" => {
                    let max_version = env_or::<u32>("FLAMEWM_WHEEL_SEAT_VERSION", 5).clamp(1, 9);
                    state.seat = Some(registry.bind(name, version.min(max_version), qh, ()));
                }
                "zwlr_virtual_pointer_manager_v1" => {
                    state.vp_manager = Some(registry.bind(name, 1, qh, ()));
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for App {
    fn event(
        state: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        (): &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities { capabilities } = event
            && let WEnum::Value(caps) = capabilities
            && caps.contains(wl_seat::Capability::Pointer)
            && state.pointer.is_none()
        {
            state.pointer = Some(seat.get_pointer(qh, ()));
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for App {
    fn event(
        state: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let protocol = std::env::var_os("FLAMEWM_WHEEL_PROTOCOL").is_some();
        match event {
            wl_pointer::Event::Enter { .. } => println!("enter {}", state.name),
            wl_pointer::Event::Leave { .. } => println!("leave {}", state.name),
            wl_pointer::Event::Motion { time, .. } => {
                println!("motion {}", state.name);
                if protocol {
                    println!("motion_time {} {time}", state.name);
                }
            }
            wl_pointer::Event::Axis { time, axis, value } => {
                println!("axis {} {axis:?} {value:.2}", state.name);
                if protocol {
                    println!("axis_time {} {time}", state.name);
                }
            }
            wl_pointer::Event::Frame if protocol => println!("frame {}", state.name),
            wl_pointer::Event::AxisSource { axis_source } if protocol => {
                println!("axis_source {} {axis_source:?}", state.name);
            }
            wl_pointer::Event::AxisStop { time, axis } if protocol => {
                println!("axis_stop {} {time} {axis:?}", state.name);
            }
            wl_pointer::Event::AxisDiscrete { axis, discrete } if protocol => {
                println!("axis_discrete {} {axis:?} {discrete}", state.name);
            }
            wl_pointer::Event::AxisValue120 { axis, value120 } if protocol => {
                println!("axis_value120 {} {axis:?} {value120}", state.name);
            }
            _ => {}
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for App {
    fn event(
        _: &mut Self,
        base: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            base.pong(serial);
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for App {
    fn event(
        state: &mut Self,
        _: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            state.pending_serial = Some(serial);
        }
    }
}

macro_rules! ignore_events {
    ($($ty:ty),*) => {$(
        impl Dispatch<$ty, ()> for App {
            fn event(_: &mut Self, _: &$ty, _: <$ty as wayland_client::Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}
ignore_events!(
    wl_compositor::WlCompositor,
    wl_shm::WlShm,
    wl_shm_pool::WlShmPool,
    wl_buffer::WlBuffer,
    wl_surface::WlSurface,
    xdg_toplevel::XdgToplevel,
    zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1,
    zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1
);

fn roundtrip(
    queue: &mut wayland_client::EventQueue<App>,
    app: &mut App,
) -> Result<(), Box<dyn std::error::Error>> {
    queue.roundtrip(app)?;
    Ok(())
}

fn run_window() -> Result<(), Box<dyn std::error::Error>> {
    let (width, height) = (320_i32, 200_i32);
    let hold = Duration::from_millis(env_or("FLAMEWM_WHEEL_HOLD_MS", 20_000));
    let conn = Connection::connect_to_env()?;
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    let _registry = conn.display().get_registry(&qh, ());
    let mut app = App {
        name: std::env::var("FLAMEWM_WHEEL_NAME").unwrap_or_else(|_| "probe".into()),
        ..App::default()
    };
    roundtrip(&mut queue, &mut app)?;
    roundtrip(&mut queue, &mut app)?;

    let compositor = app.compositor.clone().ok_or("no wl_compositor")?;
    let base = app.wm_base.clone().ok_or("no xdg_wm_base")?;
    let shm = app.shm.clone().ok_or("no wl_shm")?;
    let surface = compositor.create_surface(&qh, ());
    let xdg = base.get_xdg_surface(&surface, &qh, ());
    let toplevel = xdg.get_toplevel(&qh, ());
    toplevel.set_title(app.name.clone());
    surface.commit();

    let deadline = Instant::now() + Duration::from_secs(10);
    while app.pending_serial.is_none() {
        if Instant::now() > deadline {
            return Err("no configure from compositor".into());
        }
        roundtrip(&mut queue, &mut app)?;
    }
    xdg.ack_configure(app.pending_serial.take().unwrap_or_default());

    let stride = width * 4;
    let len = (stride * height) as usize;
    let path = PathBuf::from(std::env::var("XDG_RUNTIME_DIR")?)
        .join(format!("flame-wheel-{}", std::process::id()));
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&path)?;
    std::fs::remove_file(&path)?;
    // A solid colour per window name, so the screenshot shows which window is which.
    let shade: u8 = if app.name.len() % 2 == 0 { 0x60 } else { 0xB0 };
    file.write_all(&vec![shade; len])?;
    let pool = shm.create_pool(file.as_fd(), len as i32, &qh, ());
    let buffer = pool.create_buffer(0, width, height, stride, wl_shm::Format::Argb8888, &qh, ());
    surface.attach(Some(&buffer), 0, 0);
    surface.damage_buffer(0, 0, width, height);
    surface.commit();

    let wait = Instant::now() + Duration::from_secs(5);
    while app.pointer.is_none() && Instant::now() < wait {
        roundtrip(&mut queue, &mut app)?;
        std::thread::sleep(Duration::from_millis(20));
    }
    println!("mapped {} pointer={}", app.name, app.pointer.is_some());

    let end = Instant::now() + hold;
    while Instant::now() < end {
        roundtrip(&mut queue, &mut app)?;
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

fn run_scroll() -> Result<(), Box<dyn std::error::Error>> {
    let (x, y) = env_pair("FLAMEWM_WHEEL_POINT", (100, 100));
    let (ex, ey) = env_pair("FLAMEWM_WHEEL_EXTENT", (1280, 800));
    let value: f64 = env_or("FLAMEWM_WHEEL_VALUE", 15.0);
    let conn = Connection::connect_to_env()?;
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    let _registry = conn.display().get_registry(&qh, ());
    let mut app = App::default();
    roundtrip(&mut queue, &mut app)?;
    roundtrip(&mut queue, &mut app)?;
    let manager = app
        .vp_manager
        .clone()
        .ok_or("no zwlr_virtual_pointer_manager_v1")?;
    let seat = app.seat.clone().ok_or("no wl_seat")?;
    let vp = manager.create_virtual_pointer(Some(&seat), &qh, ());
    // The compositor takes time as milliseconds; a fixed value is fine for one motion and one axis.
    vp.motion_absolute(1, x, y, ex, ey);
    vp.frame();
    roundtrip(&mut queue, &mut app)?;
    std::thread::sleep(Duration::from_millis(300));
    vp.axis(
        2,
        wayland_client::protocol::wl_pointer::Axis::VerticalScroll,
        value,
    );
    vp.frame();
    roundtrip(&mut queue, &mut app)?;
    std::thread::sleep(Duration::from_millis(300));
    println!("scrolled {x} {y} {value}");
    Ok(())
}

/// `scrollmove`: the virtual pointer walks `FLAMEWM_WHEEL_STEPS` motion reports from the point, one
/// wheel notch after every `FLAMEWM_WHEEL_EVERY` of them, each report in its own frame, as a mouse
/// does when the wheel turns during a move. It prints `sent_axis i` for each notch.
fn run_scroll_move() -> Result<(), Box<dyn std::error::Error>> {
    let (x, y) = env_pair("FLAMEWM_WHEEL_POINT", (100, 100));
    let (ex, ey) = env_pair("FLAMEWM_WHEEL_EXTENT", (1280, 800));
    let steps: u32 = env_or("FLAMEWM_WHEEL_STEPS", 40);
    let every: u32 = env_or("FLAMEWM_WHEEL_EVERY", 5);
    let value: f64 = env_or("FLAMEWM_WHEEL_VALUE", 15.0);
    // FLAMEWM_WHEEL_REL=1 sends relative motion (zwlr `motion`, as libinput's deltas do) instead of
    // absolute; FLAMEWM_WHEEL_INTERVAL_US sets the gap between reports (1000 ~ a 1 kHz mouse).
    let relative: bool = env_or("FLAMEWM_WHEEL_REL", 0u32) == 1;
    let interval = Duration::from_micros(env_or("FLAMEWM_WHEEL_INTERVAL_US", 8000u64));
    let conn = Connection::connect_to_env()?;
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    let _registry = conn.display().get_registry(&qh, ());
    let mut app = App::default();
    roundtrip(&mut queue, &mut app)?;
    roundtrip(&mut queue, &mut app)?;
    let manager = app
        .vp_manager
        .clone()
        .ok_or("no zwlr_virtual_pointer_manager_v1")?;
    let seat = app.seat.clone().ok_or("no wl_seat")?;
    let vp = manager.create_virtual_pointer(Some(&seat), &qh, ());
    let mut time = 1u32;
    if relative {
        // Park the pointer on the window first; relative deltas then move it from there.
        vp.motion_absolute(time, x, y, ex, ey);
        vp.frame();
        time += 1;
        roundtrip(&mut queue, &mut app)?;
        std::thread::sleep(Duration::from_millis(200));
    }
    for step in 0..steps {
        if relative {
            // Alternate +/-2 so the pointer stays inside the target window for the whole run.
            vp.motion(time, if step % 2 == 0 { 2.0 } else { -2.0 }, 0.0);
        } else {
            vp.motion_absolute(time, x + 2 * step, y, ex, ey);
        }
        vp.frame();
        time += 1;
        if step % every == every - 1 {
            vp.axis(
                time,
                wayland_client::protocol::wl_pointer::Axis::VerticalScroll,
                value,
            );
            vp.frame();
            println!("sent_axis {step}");
            time += 1;
        }
        roundtrip(&mut queue, &mut app)?;
        std::thread::sleep(interval);
    }
    std::thread::sleep(Duration::from_millis(300));
    roundtrip(&mut queue, &mut app)?;
    println!("moved_scrolled steps={steps} every={every}");
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    match std::env::var("FLAMEWM_WHEEL_MODE").as_deref() {
        Ok("scroll") => run_scroll(),
        Ok("scrollmove") => run_scroll_move(),
        _ => run_window(),
    }
}
