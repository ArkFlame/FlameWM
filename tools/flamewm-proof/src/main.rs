//! `flamewm-proof`: drives a private, nested FlameWM compositor for runtime proof.
//!
//! ```text
//! flamewm-proof --socket NAME move DX DY
//! flamewm-proof --socket NAME button left|right|middle|CODE down|up
//! flamewm-proof --socket NAME key KEYCODE down|up
//! flamewm-proof --socket NAME shot OUT.png
//! ```
//!
//! Safety:
//! - `--socket` is mandatory. There is no default socket.
//! - The name must be a bare socket name (no path separators, not empty) and must differ from the
//!   live `WAYLAND_DISPLAY` of the calling session, so the tool can never drive the desktop it runs in.
//! - The target compositor only offers the virtual-input globals when it was started with
//!   `FLAMEWM_ENABLE_VIRTUAL_INPUT=1`. Without that the connection fails and nothing is sent.
//!
//! `KEYCODE` is an evdev code (`KEY_A` = 30). The compositor applies its own xkb keymap, so the
//! keymap this tool uploads is a placeholder the compositor ignores.
//!
//! `shot` captures the first output with `zwlr_screencopy_manager_v1` into shared memory and writes
//! it as RGBA PNG. A session that is locked refuses the capture, which exits 1.
//!
//! Exit codes: 0 success, 1 runtime failure, 2 usage error, 4 socket refused by the safety policy.

use std::fs::{File, OpenOptions};
use std::io::BufWriter;
use std::os::fd::AsFd;
use std::os::unix::fs::FileExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_output::WlOutput;
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::protocol::wl_shm::{self, WlShm};
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_client::protocol::{wl_pointer, wl_registry};
use wayland_client::{delegate_noop, Connection, Dispatch, Proxy, QueueHandle, WEnum};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1;
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1;
use wayland_protocols_wlr::screencopy::v1::client::zwlr_screencopy_frame_v1::{self, ZwlrScreencopyFrameV1};
use wayland_protocols_wlr::screencopy::v1::client::zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1;
use wayland_protocols_wlr::virtual_pointer::v1::client::zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1;
use wayland_protocols_wlr::virtual_pointer::v1::client::zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1;

const USAGE: &str = "usage: flamewm-proof --socket NAME (move DX DY | button BTN down|up | key KEYCODE down|up | shot OUT.png)\n\
BTN is left, right, middle or an evdev code. --socket is required and must not be the live WAYLAND_DISPLAY.";

const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;
const BTN_MIDDLE: u32 = 0x112;

/// Placeholder keymap uploaded by `key`. Its one key is evdev 30 (`A`). The compositor ignores it.
/// The NUL terminator is part of the byte count the protocol expects.
const KEYMAP: &str = "xkb_keymap {\n\
xkb_keycodes \"flamewm-proof\" { minimum = 8; maximum = 255; <AE01> = 38; };\n\
xkb_types \"flamewm-proof\" { type \"ONE_LEVEL\" { modifiers = none; map[none] = Level1; }; };\n\
xkb_compat \"flamewm-proof\" { };\n\
xkb_symbols \"flamewm-proof\" { key <AE01> { [ a ] }; };\n\
};\n";

/// `wl_keyboard.keymap_format` value for `xkb_v1`.
const KEYMAP_FORMAT_XKB_V1: u32 = 1;

#[derive(Debug, Clone, PartialEq)]
enum Command {
    MoveRelative { dx: i32, dy: i32 },
    Button { code: u32, pressed: bool },
    Key { keycode: u32, pressed: bool },
    Shot { out: PathBuf },
}

#[derive(Debug, Clone, PartialEq)]
struct Cli {
    socket: String,
    command: Command,
}

/// Parses the argument list (without the program name).
fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<Cli, String> {
    let mut socket: Option<String> = None;
    let mut rest: Vec<String> = Vec::new();
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        if arg == "--socket" {
            let value = iter.next().ok_or("--socket needs a value")?;
            if socket.replace(value).is_some() {
                return Err("--socket given twice".into());
            }
        } else if arg == "-h" || arg == "--help" {
            return Err(USAGE.into());
        } else {
            rest.push(arg);
        }
    }
    let socket = socket.ok_or("--socket is required (no default socket)")?;
    let command = parse_command(&rest)?;
    Ok(Cli { socket, command })
}

fn parse_command(words: &[String]) -> Result<Command, String> {
    match words.first().map(String::as_str) {
        Some("move") => {
            let [_, dx, dy] = words else {
                return Err("move takes DX DY".into());
            };
            Ok(Command::MoveRelative {
                dx: dx.parse().map_err(|_| "DX must be an integer")?,
                dy: dy.parse().map_err(|_| "DY must be an integer")?,
            })
        }
        Some("button") => {
            let [_, btn, state] = words else {
                return Err("button takes BTN down|up".into());
            };
            Ok(Command::Button {
                code: parse_button(btn)?,
                pressed: parse_state(state)?,
            })
        }
        Some("key") => {
            let [_, code, state] = words else {
                return Err("key takes KEYCODE down|up".into());
            };
            Ok(Command::Key {
                keycode: code.parse().map_err(|_| "KEYCODE must be an integer")?,
                pressed: parse_state(state)?,
            })
        }
        Some("shot") => {
            let [_, out] = words else {
                return Err("shot takes OUT.png".into());
            };
            Ok(Command::Shot { out: PathBuf::from(out) })
        }
        Some(other) => Err(format!("unknown command '{other}'")),
        None => Err("missing command".into()),
    }
}

fn parse_button(word: &str) -> Result<u32, String> {
    match word {
        "left" => Ok(BTN_LEFT),
        "right" => Ok(BTN_RIGHT),
        "middle" => Ok(BTN_MIDDLE),
        other => other
            .parse::<u32>()
            .map_err(|_| format!("unknown button '{other}'")),
    }
}

fn parse_state(word: &str) -> Result<bool, String> {
    match word {
        "down" => Ok(true),
        "up" => Ok(false),
        other => Err(format!("state must be down or up, got '{other}'")),
    }
}

/// Safety policy for the socket name. `live_display` is the caller's own `WAYLAND_DISPLAY`.
fn check_socket(socket: &str, live_display: Option<&str>) -> Result<(), String> {
    if socket.is_empty() {
        return Err("socket name is empty".into());
    }
    if socket.contains('/') || socket.contains('\0') {
        return Err("socket must be a bare name, not a path".into());
    }
    if let Some(live) = live_display.map(str::trim).filter(|v| !v.is_empty()) {
        if live == socket {
            return Err(format!("refusing to drive the live WAYLAND_DISPLAY '{live}'"));
        }
    }
    Ok(())
}

/// Byte order of a 4-byte shm format, as stored in memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ByteOrder {
    /// `Xrgb8888` and `Argb8888`: little-endian word `0xAARRGGBB`, so memory is `B G R X`.
    Bgrx,
    /// `Xbgr8888` and `Abgr8888`: little-endian word `0xAABBGGRR`, so memory is `R G B X`.
    Rgbx,
}

fn byte_order(format: wl_shm::Format) -> Option<ByteOrder> {
    match format {
        wl_shm::Format::Xrgb8888 | wl_shm::Format::Argb8888 => Some(ByteOrder::Bgrx),
        wl_shm::Format::Xbgr8888 | wl_shm::Format::Abgr8888 => Some(ByteOrder::Rgbx),
        _ => None,
    }
}

/// Converts a captured shm buffer to tightly packed RGBA. Alpha is forced to 255: a screenshot of an
/// opaque output. `y_invert` (from the screencopy `flags` event) reverses the row order.
fn to_rgba(
    src: &[u8],
    width: u32,
    height: u32,
    stride: u32,
    format: wl_shm::Format,
    y_invert: bool,
) -> Result<Vec<u8>, String> {
    let order = byte_order(format).ok_or_else(|| format!("unsupported shm format {format:?}"))?;
    let (w, h, s) = (width as usize, height as usize, stride as usize);
    if s < w * 4 {
        return Err(format!("stride {s} is smaller than a row of {w} pixels"));
    }
    if src.len() < s * h {
        return Err(format!("buffer holds {} bytes, need {}", src.len(), s * h));
    }
    let mut out = Vec::with_capacity(w * h * 4);
    for row in 0..h {
        let src_row = if y_invert { h - 1 - row } else { row };
        let base = src_row * s;
        for px in src[base..base + w * 4].chunks_exact(4) {
            let (r, g, b) = match order {
                ByteOrder::Bgrx => (px[2], px[1], px[0]),
                ByteOrder::Rgbx => (px[0], px[1], px[2]),
            };
            out.extend_from_slice(&[r, g, b, 255]);
        }
    }
    Ok(out)
}

fn write_png(path: &Path, width: u32, height: u32, rgba: &[u8]) -> Result<(), String> {
    let file = File::create(path).map_err(|e| format!("create {}: {e}", path.display()))?;
    let mut encoder = png::Encoder::new(BufWriter::new(file), width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder
        .write_header()
        .map_err(|e| format!("png header: {e}"))?;
    writer
        .write_image_data(rgba)
        .map_err(|e| format!("png data: {e}"))
}

struct State {
    shot: ShotState,
}

impl Default for State {
    fn default() -> Self {
        Self {
            shot: ShotState::default(),
        }
    }
}

#[derive(Debug, Default)]
struct ShotState {
    buffer: Option<BufferSpec>,
    buffer_done: bool,
    y_invert: bool,
    ready: bool,
    failed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct BufferSpec {
    format: wl_shm::Format,
    width: u32,
    height: u32,
    stride: u32,
}

delegate_noop!(State: ignore WlSeat);
delegate_noop!(State: ignore WlShm);
delegate_noop!(State: ignore WlShmPool);
delegate_noop!(State: ignore WlBuffer);
delegate_noop!(State: ignore WlOutput);
delegate_noop!(State: ignore ZwlrScreencopyManagerV1);
delegate_noop!(State: ignore ZwlrVirtualPointerManagerV1);
delegate_noop!(State: ignore ZwlrVirtualPointerV1);
delegate_noop!(State: ignore ZwpVirtualKeyboardManagerV1);
delegate_noop!(State: ignore ZwpVirtualKeyboardV1);

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrScreencopyFrameV1, ()> for State {
    fn event(
        state: &mut Self,
        _frame: &ZwlrScreencopyFrameV1,
        event: zwlr_screencopy_frame_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        use zwlr_screencopy_frame_v1::{Event, Flags};
        match event {
            Event::Buffer {
                format,
                width,
                height,
                stride,
            } => {
                if let (WEnum::Value(format), None) = (format, state.shot.buffer) {
                    state.shot.buffer = Some(BufferSpec {
                        format,
                        width,
                        height,
                        stride,
                    });
                }
            }
            Event::Flags { flags } => {
                state.shot.y_invert = matches!(flags, WEnum::Value(f) if f.contains(Flags::YInvert));
            }
            Event::BufferDone => state.shot.buffer_done = true,
            Event::Ready { .. } => state.shot.ready = true,
            Event::Failed => state.shot.failed = true,
            _ => {}
        }
    }
}

fn now_ms() -> u32 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u32)
        .unwrap_or(0)
}

fn now_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

/// Connects to the named socket inside `XDG_RUNTIME_DIR`. Only the explicit name is used.
fn connect(socket: &str) -> Result<Connection, String> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").ok_or("XDG_RUNTIME_DIR is not set")?;
    let path = PathBuf::from(dir).join(socket);
    let stream = UnixStream::connect(&path)
        .map_err(|e| format!("connect {}: {e}", path.display()))?;
    Connection::from_socket(stream).map_err(|e| format!("wayland connect: {e}"))
}

/// An anonymous file of `len` bytes for a shm pool or a keymap. It is unlinked at once, so only the
/// open descriptor exists and nothing is left behind in `XDG_RUNTIME_DIR`.
fn scratch_file(len: u64) -> Result<File, String> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").ok_or("XDG_RUNTIME_DIR is not set")?;
    let name = format!("flamewm-proof-{}-{}", std::process::id(), now_nanos());
    let path = PathBuf::from(dir).join(name);
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|e| format!("create {}: {e}", path.display()))?;
    let _ = std::fs::remove_file(&path);
    file.set_len(len).map_err(|e| format!("size scratch file: {e}"))?;
    Ok(file)
}

fn run_pointer(socket: &str, command: &Command) -> Result<(), String> {
    let conn = connect(socket)?;
    let (globals, mut queue) =
        registry_queue_init::<State>(&conn).map_err(|e| format!("registry: {e}"))?;
    let qh = queue.handle();
    let manager: ZwlrVirtualPointerManagerV1 = globals
        .bind(&qh, 1..=2, ())
        .map_err(|e| format!("zwlr_virtual_pointer_manager_v1 not offered (is FLAMEWM_ENABLE_VIRTUAL_INPUT=1 set on the target?): {e}"))?;
    let seat: WlSeat = globals
        .bind(&qh, 1..=8, ())
        .map_err(|e| format!("wl_seat: {e}"))?;
    let pointer = manager.create_virtual_pointer(Some(&seat), &qh, ());
    let time = now_ms();
    match *command {
        Command::MoveRelative { dx, dy } => {
            pointer.motion(time, f64::from(dx), f64::from(dy));
        }
        Command::Button { code, pressed } => {
            let state = if pressed {
                wl_pointer::ButtonState::Pressed
            } else {
                wl_pointer::ButtonState::Released
            };
            pointer.button(time, code, state);
        }
        _ => return Err("not a pointer command".into()),
    }
    pointer.frame();
    conn.flush().map_err(|e| format!("flush: {e}"))?;
    let mut state = State::default();
    queue
        .roundtrip(&mut state)
        .map_err(|e| format!("roundtrip: {e}"))?;
    Ok(())
}

fn run_key(socket: &str, keycode: u32, pressed: bool) -> Result<(), String> {
    let conn = connect(socket)?;
    let (globals, mut queue) =
        registry_queue_init::<State>(&conn).map_err(|e| format!("registry: {e}"))?;
    let qh = queue.handle();
    let manager: ZwpVirtualKeyboardManagerV1 = globals
        .bind(&qh, 1..=1, ())
        .map_err(|e| format!("zwp_virtual_keyboard_manager_v1 not offered (is FLAMEWM_ENABLE_VIRTUAL_INPUT=1 set on the target?): {e}"))?;
    let seat: WlSeat = globals
        .bind(&qh, 1..=8, ())
        .map_err(|e| format!("wl_seat: {e}"))?;
    let keyboard = manager.create_virtual_keyboard(&seat, &qh, ());
    // The protocol requires a keymap before the first key. The NUL terminator is counted in `size`.
    let mut keymap_bytes = KEYMAP.as_bytes().to_vec();
    keymap_bytes.push(0);
    let keymap = scratch_file(keymap_bytes.len() as u64)?;
    keymap
        .write_all_at(&keymap_bytes, 0)
        .map_err(|e| format!("write keymap: {e}"))?;
    keyboard.keymap(
        KEYMAP_FORMAT_XKB_V1,
        keymap.as_fd(),
        keymap_bytes.len() as u32,
    );
    // Wire state: 1 pressed, 0 released. `keycode` is an evdev code.
    keyboard.key(now_ms(), keycode, u32::from(pressed));
    conn.flush().map_err(|e| format!("flush: {e}"))?;
    let mut state = State::default();
    queue
        .roundtrip(&mut state)
        .map_err(|e| format!("roundtrip: {e}"))?;
    Ok(())
}

fn run_shot(socket: &str, out: &Path) -> Result<(), String> {
    let conn = connect(socket)?;
    let (globals, mut queue) =
        registry_queue_init::<State>(&conn).map_err(|e| format!("registry: {e}"))?;
    let qh = queue.handle();
    let manager: ZwlrScreencopyManagerV1 = globals
        .bind(&qh, 1..=3, ())
        .map_err(|e| format!("zwlr_screencopy_manager_v1 not offered: {e}"))?;
    let shm: WlShm = globals
        .bind(&qh, 1..=1, ())
        .map_err(|e| format!("wl_shm not offered: {e}"))?;
    let output: WlOutput = globals
        .bind(&qh, 1..=4, ())
        .map_err(|e| format!("wl_output not offered: {e}"))?;
    let mut state = State::default();
    let frame = manager.capture_output(0, &output, &qh, ());
    // Wait for the buffer description. From version 3 the frame also says when all are sent.
    let spec = loop {
        queue
            .blocking_dispatch(&mut state)
            .map_err(|e| format!("dispatch: {e}"))?;
        if state.shot.failed {
            return Err("compositor refused the capture (session locked or no frame)".into());
        }
        match state.shot.buffer {
            Some(spec) if state.shot.buffer_done || frame.version() < 3 => break spec,
            _ => {}
        }
    };
    let len = spec.stride as usize * spec.height as usize;
    let pool_file = scratch_file(len as u64)?;
    let pool: WlShmPool = shm.create_pool(pool_file.as_fd(), len as i32, &qh, ());
    let buffer: WlBuffer = pool.create_buffer(
        0,
        spec.width as i32,
        spec.height as i32,
        spec.stride as i32,
        spec.format,
        &qh,
        (),
    );
    frame.copy(&buffer);
    conn.flush().map_err(|e| format!("flush: {e}"))?;
    loop {
        queue
            .blocking_dispatch(&mut state)
            .map_err(|e| format!("dispatch: {e}"))?;
        if state.shot.failed {
            return Err("compositor failed the copy".into());
        }
        if state.shot.ready {
            break;
        }
    }
    // The compositor wrote through its own mapping of the same file, so a positional read sees it.
    let mut pixels = vec![0u8; len];
    pool_file
        .read_exact_at(&mut pixels, 0)
        .map_err(|e| format!("read capture: {e}"))?;
    let rgba = to_rgba(
        &pixels,
        spec.width,
        spec.height,
        spec.stride,
        spec.format,
        state.shot.y_invert,
    )?;
    write_png(out, spec.width, spec.height, &rgba)?;
    buffer.destroy();
    Ok(())
}

fn main() -> ExitCode {
    let cli = match parse_args(std::env::args().skip(1)) {
        Ok(cli) => cli,
        Err(msg) => {
            eprintln!("flamewm-proof: {msg}");
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    let live = std::env::var("WAYLAND_DISPLAY").ok();
    if let Err(msg) = check_socket(&cli.socket, live.as_deref()) {
        eprintln!("flamewm-proof: {msg}");
        return ExitCode::from(4);
    }
    let result = match &cli.command {
        Command::MoveRelative { .. } | Command::Button { .. } => {
            run_pointer(&cli.socket, &cli.command)
        }
        Command::Key { keycode, pressed } => run_key(&cli.socket, *keycode, *pressed),
        Command::Shot { out } => run_shot(&cli.socket, out),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("flamewm-proof: {msg}");
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| (*w).to_string()).collect()
    }

    #[test]
    fn socket_is_required() {
        assert!(parse_args(args(&["move", "1", "2"])).is_err());
    }

    #[test]
    fn parses_move_and_socket_in_either_position() {
        let cli = parse_args(args(&["--socket", "fw-test", "move", "-5", "10"])).unwrap();
        assert_eq!(cli.socket, "fw-test");
        assert_eq!(cli.command, Command::MoveRelative { dx: -5, dy: 10 });
    }

    #[test]
    fn parses_button_names_and_codes() {
        let cli = parse_args(args(&["--socket", "s", "button", "left", "down"])).unwrap();
        assert_eq!(cli.command, Command::Button { code: BTN_LEFT, pressed: true });
        let cli = parse_args(args(&["--socket", "s", "button", "273", "up"])).unwrap();
        assert_eq!(cli.command, Command::Button { code: 273, pressed: false });
        assert!(parse_args(args(&["--socket", "s", "button", "thumb", "up"])).is_err());
    }

    #[test]
    fn parses_key_and_shot_shapes() {
        let cli = parse_args(args(&["--socket", "s", "key", "30", "down"])).unwrap();
        assert_eq!(cli.command, Command::Key { keycode: 30, pressed: true });
        let cli = parse_args(args(&["--socket", "s", "shot", "/tmp/x.png"])).unwrap();
        assert_eq!(cli.command, Command::Shot { out: PathBuf::from("/tmp/x.png") });
    }

    #[test]
    fn rejects_bad_arity_and_unknown_commands() {
        assert!(parse_args(args(&["--socket", "s", "move", "1"])).is_err());
        assert!(parse_args(args(&["--socket", "s", "key", "30", "press"])).is_err());
        assert!(parse_args(args(&["--socket", "s", "tap"])).is_err());
        assert!(parse_args(args(&["--socket", "s"])).is_err());
        assert!(parse_args(args(&["--socket"])).is_err());
    }

    #[test]
    fn refuses_the_live_display_and_paths() {
        assert!(check_socket("wayland-1", Some("wayland-1")).is_err());
        assert!(check_socket("wayland-1", Some(" wayland-1 ")).is_err());
        assert!(check_socket("../wayland-1", None).is_err());
        assert!(check_socket("", None).is_err());
        assert!(check_socket("fw-test", Some("wayland-1")).is_ok());
        assert!(check_socket("fw-test", None).is_ok());
        assert!(check_socket("fw-test", Some("")).is_ok());
    }

    #[test]
    fn xrgb_rows_become_opaque_rgba() {
        // One 2x1 row: pixel 0 is pure red (B G R X = 00 00 FF 00), pixel 1 is blue (FF 00 00 00).
        let src = [0x00, 0x00, 0xFF, 0x00, 0xFF, 0x00, 0x00, 0x00];
        let out = to_rgba(&src, 2, 1, 8, wl_shm::Format::Xrgb8888, false).unwrap();
        assert_eq!(out, vec![255, 0, 0, 255, 0, 0, 255, 255]);
    }

    #[test]
    fn xbgr_rows_are_read_in_rgb_memory_order() {
        let src = [0xFF, 0x00, 0x00, 0x00];
        let out = to_rgba(&src, 1, 1, 4, wl_shm::Format::Xbgr8888, false).unwrap();
        assert_eq!(out, vec![255, 0, 0, 255]);
    }

    #[test]
    fn y_invert_reverses_rows_and_stride_padding_is_skipped() {
        // Two rows of one pixel, stride 8: row 0 = green, row 1 = white, padding bytes are 0xAA.
        let src = [0x00, 0xFF, 0x00, 0x00, 0xAA, 0xAA, 0xAA, 0xAA, 0xFF, 0xFF, 0xFF, 0x00, 0xAA, 0xAA, 0xAA, 0xAA];
        let plain = to_rgba(&src, 1, 2, 8, wl_shm::Format::Xrgb8888, false).unwrap();
        assert_eq!(plain, vec![0, 255, 0, 255, 255, 255, 255, 255]);
        let flipped = to_rgba(&src, 1, 2, 8, wl_shm::Format::Xrgb8888, true).unwrap();
        assert_eq!(flipped, vec![255, 255, 255, 255, 0, 255, 0, 255]);
    }

    #[test]
    fn rejects_short_buffers_small_strides_and_unknown_formats() {
        assert!(to_rgba(&[0; 4], 1, 2, 4, wl_shm::Format::Xrgb8888, false).is_err());
        assert!(to_rgba(&[0; 8], 2, 1, 4, wl_shm::Format::Xrgb8888, false).is_err());
        assert!(to_rgba(&[0; 4], 1, 1, 4, wl_shm::Format::Rgb565, false).is_err());
    }

    #[test]
    fn keymap_upload_is_nul_terminated_xkb_text() {
        assert!(KEYMAP.starts_with("xkb_keymap {"));
        assert!(KEYMAP.trim_end().ends_with("};"));
        assert!(KEYMAP.contains("xkb_symbols"));
    }
}
