use std::fs::OpenOptions;
use std::io::{Seek, SeekFrom, Write};
use std::os::fd::AsFd;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use wayland_client::protocol::{wl_buffer, wl_callback, wl_compositor, wl_registry, wl_shm, wl_shm_pool, wl_surface};
use wayland_client::{Connection, Dispatch, QueueHandle};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

#[derive(Default)]
struct App {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    base: Option<xdg_wm_base::XdgWmBase>,
    surface: Option<wl_surface::WlSurface>,
    xdg: Option<xdg_surface::XdgSurface>,
    toplevel: Option<xdg_toplevel::XdgToplevel>,
    pending_size: Option<(i32, i32)>,
    serial: Option<u32>,
    configures: u32,
    commits: u32,
    final_size: (i32, i32),
    closed: bool,
}

impl Dispatch<wl_registry::WlRegistry, ()> for App {
    fn event(s: &mut Self, r: &wl_registry::WlRegistry, e: wl_registry::Event, _: &(), _: &Connection, q: &QueueHandle<Self>) {
        if let wl_registry::Event::Global { name, interface, version } = e {
            match interface.as_str() {
                "wl_compositor" => s.compositor = Some(r.bind(name, version.min(4), q, ())),
                "wl_shm" => s.shm = Some(r.bind(name, 1, q, ())),
                "xdg_wm_base" => s.base = Some(r.bind(name, 1, q, ())),
                _ => {}
            }
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for App {
    fn event(_: &mut Self, p: &xdg_wm_base::XdgWmBase, e: xdg_wm_base::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let xdg_wm_base::Event::Ping { serial } = e { p.pong(serial); }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, ()> for App {
    fn event(s: &mut Self, _: &xdg_toplevel::XdgToplevel, e: xdg_toplevel::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match e {
            xdg_toplevel::Event::Close => s.closed = true,
            xdg_toplevel::Event::Configure { width, height, .. } => {
                s.pending_size = Some((if width == 0 { 640 } else { width }, if height == 0 { 400 } else { height }));
            }
            _ => {}
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for App {
    fn event(s: &mut Self, _: &xdg_surface::XdgSurface, e: xdg_surface::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let xdg_surface::Event::Configure { serial } = e { s.serial = Some(serial); }
    }
}

macro_rules! ignore {
    ($($t:ty),*) => {$(
        impl Dispatch<$t, ()> for App {
            fn event(_: &mut Self, _: &$t, _: <$t as wayland_client::Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}
ignore!(wl_callback::WlCallback, wl_compositor::WlCompositor, wl_shm::WlShm, wl_shm_pool::WlShmPool, wl_buffer::WlBuffer, wl_surface::WlSurface);

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let run_secs = std::env::args().skip_while(|a| a != "--run-secs").nth(1).map(|v| v.parse::<u64>()).transpose()?.unwrap_or(15);
    let start = Instant::now();
    let conn = Connection::connect_to_env()?;
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    let _registry = conn.display().get_registry(&qh, ());
    let mut app = App::default();
    queue.roundtrip(&mut app)?;
    let compositor = app.compositor.clone().ok_or("no wl_compositor")?;
    let shm = app.shm.clone().ok_or("no wl_shm")?;
    let base = app.base.clone().ok_or("no xdg_wm_base")?;
    let surface = compositor.create_surface(&qh, ());
    let xdg = base.get_xdg_surface(&surface, &qh, ());
    let top = xdg.get_toplevel(&qh, ());
    top.set_title("FlameWM-Wayland-Resize-Check".into());
    top.set_app_id("FlameWM-Wayland-Resize-Check".into());
    surface.commit();
    app.surface = Some(surface.clone());
    app.xdg = Some(xdg.clone());
    app.toplevel = Some(top);
    let deadline = start + Duration::from_secs(10);
    while app.serial.is_none() {
        if Instant::now() >= deadline { return Err("initial configure timeout".into()); }
        queue.roundtrip(&mut app)?;
    }
    let runtime = PathBuf::from(std::env::var("XDG_RUNTIME_DIR")?);
    let path = runtime.join(format!("flamewm-wayland-resize-{}", std::process::id()));
    let mut file = OpenOptions::new().read(true).write(true).create_new(true).open(&path)?;
    std::fs::remove_file(path)?;
    let mut buffer: Option<wl_buffer::WlBuffer> = None;
    // Block until the compositor sends something; a timer thread issues one wl_display.sync at the
    // deadline so the wait ends. (A roundtrip loop here spun the compositor at ~60k turns/s and
    // polluted every idle CPU reading taken with this client.)
    let waker_conn = conn.clone();
    let waker_qh = qh.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(run_secs).saturating_sub(start.elapsed()));
        let _callback = waker_conn.display().sync(&waker_qh, ());
        let _ = waker_conn.flush();
        std::thread::sleep(Duration::from_secs(2));
    });
    while !app.closed && start.elapsed() < Duration::from_secs(run_secs) {
        if let (Some(serial), Some((w, h))) = (app.serial.take(), app.pending_size.take()) {
            let (w, h) = (w.max(1), h.max(1));
            let bytes = vec![0xC1, 0x86, 0x2E, 0xFF].repeat((w * h) as usize);
            file.set_len(0)?;
            file.seek(SeekFrom::Start(0))?;
            file.write_all(&bytes)?;
            let pool = shm.create_pool(file.as_fd(), (w * h * 4) as i32, &qh, ());
            let next = pool.create_buffer(0, w, h, w * 4, wl_shm::Format::Argb8888, &qh, ());
            if let Some(old) = buffer.replace(next) { old.destroy(); }
            xdg.ack_configure(serial);
            surface.attach(buffer.as_ref(), 0, 0);
            surface.damage_buffer(0, 0, w, h);
            surface.commit();
            app.configures += 1;
            app.commits += 1;
            app.final_size = (w, h);
            println!("CONFIGURE w={w} h={h} serial={serial} t_ms={}", start.elapsed().as_millis());
        }
        queue.blocking_dispatch(&mut app)?;
    }
    println!("SUMMARY configures={} commits={} final_w={} final_h={}", app.configures, app.commits, app.final_size.0, app.final_size.1);
    Ok(())
}
