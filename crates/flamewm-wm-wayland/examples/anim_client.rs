//! Animating xdg-shell client for frame-time measurement.
//!
//! One `wl_shm` window (two buffers in one unlinked file) repainted on every `wl_surface.frame`
//! callback: a bright bar sweeps across a gradient background, so the compositor has real damage
//! on every frame. Environment:
//! - `FLAMEWM_ANIM_SECS` (default `10`): run length.
//! - `FLAMEWM_ANIM_SIZE` (default `640x480`): window size in logical pixels.
//! - `FLAMEWM_ANIM_TITLE` (default `FlameWM-Anim-Client`).
//!
//! Prints one line at exit: `ANIM frames=N mean_ms=X p95_ms=Y fps=Z`, where each sample is the
//! time from commit to the matching frame callback (compositor pacing plus the client's own paint).

use std::fs::OpenOptions;
use std::io::{Seek, SeekFrom, Write};
use std::os::fd::AsFd;
use std::time::{Duration, Instant};

use wayland_client::protocol::{
    wl_buffer, wl_callback, wl_compositor, wl_output, wl_registry, wl_shm, wl_shm_pool, wl_surface,
};
use wayland_client::{Connection, Dispatch, QueueHandle};
use wayland_protocols::wp::fractional_scale::v1::client::{
    wp_fractional_scale_manager_v1, wp_fractional_scale_v1,
};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

#[derive(Default)]
struct App {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    frac_mgr: Option<wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1>,
    output_scale: Option<i32>,
    preferred_120: Option<u32>,
    configured: bool,
    closed: bool,
    frame_done: bool,
}

impl Dispatch<wl_output::WlOutput, ()> for App {
    fn event(
        s: &mut Self,
        _: &wl_output::WlOutput,
        e: wl_output::Event,
        &(): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Scale { factor } = e {
            s.output_scale = Some(factor);
        }
    }
}

impl Dispatch<wp_fractional_scale_v1::WpFractionalScaleV1, ()> for App {
    fn event(
        s: &mut Self,
        _: &wp_fractional_scale_v1::WpFractionalScaleV1,
        e: wp_fractional_scale_v1::Event,
        &(): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = e {
            s.preferred_120 = Some(scale);
        }
    }
}

macro_rules! ignore_proto {
    ($($t:ty),*) => {$(
        impl Dispatch<$t, ()> for App {
            fn event(_: &mut Self, _: &$t, _: <$t as wayland_client::Proxy>::Event, &(): &(), _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}
ignore_proto!(wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1);

impl Dispatch<wl_registry::WlRegistry, ()> for App {
    fn event(
        s: &mut Self,
        r: &wl_registry::WlRegistry,
        e: wl_registry::Event,
        &(): &(),
        _: &Connection,
        q: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = e
        {
            match interface.as_str() {
                "wl_compositor" => s.compositor = Some(r.bind(name, version.min(4), q, ())),
                "wl_shm" => s.shm = Some(r.bind(name, 1, q, ())),
                "xdg_wm_base" => s.wm_base = Some(r.bind(name, 1, q, ())),
                "wp_fractional_scale_manager_v1" => s.frac_mgr = Some(r.bind(name, 1, q, ())),
                "wl_output" => {
                    let _output: wl_output::WlOutput = r.bind(name, version.min(2), q, ());
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for App {
    fn event(
        _: &mut Self,
        p: &xdg_wm_base::XdgWmBase,
        e: xdg_wm_base::Event,
        &(): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = e {
            p.pong(serial);
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for App {
    fn event(
        s: &mut Self,
        p: &xdg_surface::XdgSurface,
        e: xdg_surface::Event,
        &(): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = e {
            p.ack_configure(serial);
            s.configured = true;
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, ()> for App {
    fn event(
        s: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        e: xdg_toplevel::Event,
        &(): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_toplevel::Event::Close = e {
            s.closed = true;
        }
    }
}

impl Dispatch<wl_callback::WlCallback, ()> for App {
    fn event(
        s: &mut Self,
        _: &wl_callback::WlCallback,
        e: wl_callback::Event,
        &(): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = e {
            s.frame_done = true;
        }
    }
}

macro_rules! ignore {
    ($($t:ty),*) => {$(
        impl Dispatch<$t, ()> for App {
            fn event(_: &mut Self, _: &$t, _: <$t as wayland_client::Proxy>::Event, &(): &(), _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}
ignore!(
    wl_compositor::WlCompositor,
    wl_shm::WlShm,
    wl_shm_pool::WlShmPool,
    wl_buffer::WlBuffer,
    wl_surface::WlSurface
);

/// Paints frame `n` as ARGB8888 (little-endian bytes B, G, R, A): a vertical gradient with a bright
/// 96-px bar whose x position advances 9 px per frame and wraps.
fn draw(pixels: &mut [u8], w: usize, h: usize, n: u64) {
    let bar = ((n * 9) as usize) % (w + 96);
    for (y, row) in pixels.chunks_exact_mut(w * 4).enumerate() {
        let g = (y * 255 / h) as u8;
        for (x, px) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (r, gg, b) = if x >= bar && x < bar + 96 {
                (255, 200, 40)
            } else {
                (30, g, 90 + (x * 120 / w) as u8)
            };
            px.copy_from_slice(&[b, gg, r, 0xFF]);
        }
    }
}

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_owned())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let secs: u64 = env_or("FLAMEWM_ANIM_SECS", "10").parse()?;
    let size = env_or("FLAMEWM_ANIM_SIZE", "640x480");
    let (w, h) = size
        .split_once('x')
        .and_then(|(a, b)| Some((a.parse::<usize>().ok()?, b.parse::<usize>().ok()?)))
        .ok_or("FLAMEWM_ANIM_SIZE must be WxH")?;
    let title = env_or("FLAMEWM_ANIM_TITLE", "FlameWM-Anim-Client");

    let conn = Connection::connect_to_env()?;
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    let _registry = conn.display().get_registry(&qh, ());
    let mut app = App::default();
    queue.roundtrip(&mut app)?;
    let compositor = app.compositor.clone().ok_or("no wl_compositor")?;
    let shm = app.shm.clone().ok_or("no wl_shm")?;
    let wm_base = app.wm_base.clone().ok_or("no xdg_wm_base")?;

    let surface = compositor.create_surface(&qh, ());
    let xdg = wm_base.get_xdg_surface(&surface, &qh, ());
    let top = xdg.get_toplevel(&qh, ());
    top.set_title(title.clone());
    top.set_app_id("FlameWM-Anim-Client".into());
    surface.commit();
    let _fractional = app
        .frac_mgr
        .clone()
        .map(|m| m.get_fractional_scale(&surface, &qh, ()));
    while !app.configured {
        queue.blocking_dispatch(&mut app)?;
    }
    // One extra roundtrip so the output's `scale` and the fractional `preferred_scale` arrive.
    queue.roundtrip(&mut app)?;
    println!(
        "SCALE wl_output={} preferred_120={}",
        app.output_scale
            .map_or_else(|| "none".to_owned(), |s| s.to_string()),
        app.preferred_120
            .map_or_else(|| "none".to_owned(), |s| s.to_string())
    );

    let slot_bytes = w * h * 4;
    let runtime = std::path::PathBuf::from(std::env::var("XDG_RUNTIME_DIR")?);
    let path = runtime.join(format!("flamewm-anim-{}", std::process::id()));
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&path)?;
    std::fs::remove_file(path)?;
    file.set_len((slot_bytes * 2) as u64)?;
    let pool = shm.create_pool(file.as_fd(), (slot_bytes * 2) as i32, &qh, ());
    let stride = (w * 4) as i32;
    let bufs = [
        pool.create_buffer(
            0,
            w as i32,
            h as i32,
            stride,
            wl_shm::Format::Argb8888,
            &qh,
            (),
        ),
        pool.create_buffer(
            slot_bytes as i32,
            w as i32,
            h as i32,
            stride,
            wl_shm::Format::Argb8888,
            &qh,
            (),
        ),
    ];

    let mut pixels = vec![0u8; slot_bytes];
    let start = Instant::now();
    let mut samples_us: Vec<u64> = Vec::new();
    while start.elapsed() < Duration::from_secs(secs) && !app.closed {
        let n = samples_us.len() as u64;
        let slot = (n % 2) as usize;
        draw(&mut pixels, w, h, n);
        file.seek(SeekFrom::Start((slot * slot_bytes) as u64))?;
        file.write_all(&pixels)?;
        surface.attach(Some(&bufs[slot]), 0, 0);
        surface.damage_buffer(0, 0, w as i32, h as i32);
        app.frame_done = false;
        let _callback = surface.frame(&qh, ());
        let t0 = Instant::now();
        surface.commit();
        while !app.frame_done && !app.closed {
            queue.blocking_dispatch(&mut app)?;
        }
        samples_us.push(t0.elapsed().as_micros() as u64);
    }

    let frames = samples_us.len();
    let mut sorted = samples_us.clone();
    sorted.sort_unstable();
    let mean_ms = if frames == 0 {
        0.0
    } else {
        samples_us.iter().sum::<u64>() as f64 / frames as f64 / 1000.0
    };
    let p95_ms = sorted
        .get(frames.saturating_mul(95) / 100)
        .copied()
        .unwrap_or(0) as f64
        / 1000.0;
    let fps = frames as f64 / start.elapsed().as_secs_f64();
    println!(
        "ANIM frames={frames} mean_ms={mean_ms:.2} p95_ms={p95_ms:.2} fps={fps:.1} size={w}x{h}"
    );
    Ok(())
}
