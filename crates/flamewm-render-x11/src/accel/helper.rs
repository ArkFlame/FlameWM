//! GPU work in a child process, `flamewm-gpu-helper`. The parent never loads a GL driver, so
//! ending the child (a switch to CPU, or dropping the slot) returns the driver's memory to the OS.
//!
//! Wire format: every message is a `u32` little-endian length, then the body. A request body is
//! `width u32, height u32, frame (u32 len + bytes), op count u32, ops`. A reply body is a status
//! byte, then the frame bytes (status 0) or UTF-8 error text (status 1). The helper's first reply
//! carries its device name, or the reason GL could not start.

use super::*;
use flamewm_api::child_wait;
use flamewm_render_core::{PixelBackend, PixelOp, RoundedRect};
use std::io::{self, Read, Write};
use std::os::raw::{c_int, c_short, c_ulong};
use std::os::unix::io::{AsRawFd, RawFd};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

const ENV_HELPER: &str = "FLAMEWM_GPU_HELPER";
const HELPER_NAME: &str = "flamewm-gpu-helper";

const ENV_EGL_VENDOR: &str = "__EGL_VENDOR_LIBRARY_FILENAMES";
const MESA_EGL_VENDOR: &str = "/usr/share/glvnd/egl_vendor.d/50_mesa.json";

/// The EGL vendor file to force on the helper: Mesa's, when installed and the user chose none.
fn mesa_vendor_override(user_set: bool, mesa_present: bool) -> Option<&'static str> {
    (!user_set && mesa_present).then_some(MESA_EGL_VENDOR)
}

/// Deadline for one per-frame request and reply.
const EXCHANGE_DEADLINE: Duration = Duration::from_millis(1000);
/// Deadline for the first reply of a freshly spawned child, which carries the device name. Driver
/// and device init on a cold start can outlast a frame budget, so it gets its own, longer limit.
/// Not measured on hardware yet; `helper startup` in the stderr log reports the time each start took.
const STARTUP_DEADLINE: Duration = Duration::from_millis(3000);
/// Largest device-name reply accepted during the startup handshake.
const MAX_HANDSHAKE_REPLY: usize = 64 * 1024;
/// Largest request body the helper accepts. A frame reply is never larger than its request frame.
const MAX_HELPER_MESSAGE: usize = 1 << 30;
/// The error text of a helper exchange that missed its deadline. `device.rs` matches it to retry
/// a hardware start that was only slow.
pub(super) const REPLY_TIMEOUT: &str = "helper reply timed out";
/// Longest the drop path waits for a killed child to exit. A child in uninterruptible sleep (a GPU
/// driver lock) ignores SIGKILL until the kernel releases it, and the drop runs on the quick-control
/// host's thread, so it must not wait for that. Past this bound the child goes to a reaper thread.
const REAP_WAIT_LIMIT: Duration = Duration::from_millis(100);
const REAP_FIRST_PAUSE: Duration = Duration::from_millis(2);
const REAP_MAX_PAUSE: Duration = Duration::from_millis(20);

/// Which GL device the helper child opens. Only hardware GL is started: a software rasteriser
/// (llvmpipe) is never used, so the child never runs a second software context.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GpuMode {
    Hardware,
}

const TAG_FILL: u8 = 0;
const TAG_BLUR: u8 = 1;
const TAG_MASK: u8 = 2;
const TAG_IMAGE: u8 = 3;
const TAG_BACKDROP: u8 = 4;
const TAG_FILL_CLIPPED: u8 = 5;

/// A GPU slot whose device lives in a child process. Dropping it kills the child.
pub(super) struct RemoteGpu {
    /// `None` only after `Drop` has taken the child to reap it.
    child: Option<Child>,
    stdin: ChildStdin,
    stdout: ChildStdout,
    device: String,
    /// Retained wire scratch: one request body and one reply body, so a batch never allocates a
    /// whole-frame buffer per call.
    request: Vec<u8>,
    reply: Vec<u8>,
}

impl RemoteGpu {
    pub(super) fn spawn(mode: GpuMode) -> Result<Self, String> {
        let GpuMode::Hardware = mode;
        let program = helper_path()?;
        let vendor = mesa_vendor_override(
            std::env::var_os(ENV_EGL_VENDOR).is_some(),
            Path::new(MESA_EGL_VENDOR).exists(),
        );
        if let Some(vendor) = vendor {
            // Prefer the Mesa (integrated) GPU. Mesa without a usable device may offer a software
            // rasteriser, which is never used; either failure retries with the system's EGL choice.
            match Self::start(&program, mode, Some(vendor)) {
                Ok(remote) if !super::classifier::is_software_renderer(&remote.device) => {
                    return Ok(remote);
                }
                Ok(remote) => eprintln!(
                    "flamewm-render-x11: Mesa EGL helper is software ({}), using system EGL",
                    remote.device
                ),
                Err(error) => eprintln!(
                    "flamewm-render-x11: Mesa EGL helper failed ({error}), using system EGL"
                ),
            }
        }
        Self::start(&program, mode, None)
    }

    /// Starts one helper and reads its handshake. `egl_vendor` is set on this child only.
    fn start(program: &Path, mode: GpuMode, egl_vendor: Option<&str>) -> Result<Self, String> {
        let mut command = Command::new(program);
        if let Some(vendor) = egl_vendor {
            command.env(ENV_EGL_VENDOR, vendor);
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|error| format!("failed to start {}: {error}", program.display()))?;
        let stdin = child.stdin.take().ok_or("helper stdin is missing")?;
        let stdout = child.stdout.take().ok_or("helper stdout is missing")?;
        let mut remote = Self {
            child: Some(child),
            stdin,
            stdout,
            device: String::new(),
            request: Vec::new(),
            reply: Vec::new(),
        };
        let started = Instant::now();
        pipe_exchange_with_deadline(
            remote.child.as_mut(),
            None,
            &mut remote.stdout,
            &mut remote.reply,
            MAX_HANDSHAKE_REPLY,
            STARTUP_DEADLINE,
        )?;
        eprintln!(
            "flamewm-render-x11: helper {mode:?} startup handshake took {} ms",
            started.elapsed().as_millis()
        );
        remote.device = String::from_utf8_lossy(reply_payload(&remote.reply)?).into_owned();
        Ok(remote)
    }

    /// Sends `self.request` and reads the reply into `self.reply`, both under one deadline.
    /// A reply longer than `max_reply` bytes is rejected before its buffer is sized.
    fn exchange(&mut self, max_reply: usize) -> Result<(), String> {
        pipe_exchange_with_deadline(
            self.child.as_mut(),
            Some((&mut self.stdin, self.request.as_slice())),
            &mut self.stdout,
            &mut self.reply,
            max_reply,
            EXCHANGE_DEADLINE,
        )
    }
}

/// Runs one helper exchange with no helper thread: both pipe ends are driven by `poll` against one
/// deadline. A child that stops reading stdin or stops replying is killed on timeout, and the
/// caller turns the error into `FallbackReason::DeviceLost` and paints the frame on the CPU raster.
fn pipe_exchange_with_deadline(
    child: Option<&mut Child>,
    send: Option<(&mut ChildStdin, &[u8])>,
    stdout: &mut ChildStdout,
    reply: &mut Vec<u8>,
    max_reply: usize,
    deadline: Duration,
) -> Result<(), String> {
    let until = Instant::now() + deadline;
    let outcome = exchange_until(send, stdout, reply, max_reply, until);
    if let Err(error) = &outcome
        && error == REPLY_TIMEOUT
        && let Some(child) = child
    {
        let _ = child.kill();
    }
    outcome
}

fn exchange_until(
    send: Option<(&mut ChildStdin, &[u8])>,
    stdout: &mut ChildStdout,
    reply: &mut Vec<u8>,
    max_reply: usize,
    until: Instant,
) -> Result<(), String> {
    if let Some((stdin, request)) = send {
        write_frame_until(stdin, request, until)?;
    }
    let mut len = [0_u8; 4];
    read_until(stdout, &mut len, until)?;
    let len = u32::from_le_bytes(len) as usize;
    if len > max_reply {
        return Err(format!("helper reply is too large: {len} bytes"));
    }
    // `read_until` fills every byte or fails, so the buffer needs no clear and no zero-fill of its
    // existing bytes; `resize` only touches bytes beyond the current length.
    reply.resize(len, 0);
    read_until(stdout, reply, until)
}

/// `struct pollfd` from `<poll.h>`.
#[repr(C)]
struct PollFd {
    fd: c_int,
    events: c_short,
    revents: c_short,
}

const POLLIN: c_short = 0x001;
const POLLOUT: c_short = 0x004;

unsafe extern "C" {
    fn poll(fds: *mut PollFd, nfds: c_ulong, timeout: c_int) -> c_int;
}

/// Waits until `fd` is ready for `events`, or until `until` passes (`REPLY_TIMEOUT`). A signal
/// restarts the wait with the time that is left, so the deadline holds even when signals arrive.
fn wait_ready(fd: RawFd, events: c_short, until: Instant) -> Result<(), String> {
    loop {
        // Round up: a sub-millisecond remainder still waits instead of timing out at once.
        let remaining_ms = until
            .saturating_duration_since(Instant::now())
            .as_nanos()
            .div_ceil(1_000_000);
        let timeout = i32::try_from(remaining_ms).unwrap_or(i32::MAX);
        let mut fds = PollFd {
            fd,
            events,
            revents: 0,
        };
        // SAFETY: `fds` is one valid `pollfd` that lives for the whole call.
        match unsafe { poll(&raw mut fds, 1, timeout) } {
            1.. => return Ok(()),
            0 => return Err(REPLY_TIMEOUT.to_owned()),
            _ => {
                let error = io::Error::last_os_error();
                if error.kind() != io::ErrorKind::Interrupted {
                    return Err(format!("helper wait failed: {error}"));
                }
            }
        }
    }
}

/// Fills `buf` from `input` before `until`. Each read follows a readiness report, so it returns
/// with the bytes that are there instead of waiting for the whole buffer.
fn read_until(
    input: &mut (impl Read + AsRawFd),
    buf: &mut [u8],
    until: Instant,
) -> Result<(), String> {
    let mut filled = 0;
    while filled < buf.len() {
        wait_ready(input.as_raw_fd(), POLLIN, until)?;
        match input.read(&mut buf[filled..]) {
            Ok(0) => return Err("helper read failed: unexpected end of file".to_owned()),
            Ok(n) => filled += n,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(format!("helper read failed: {error}")),
        }
    }
    Ok(())
}

/// Writes `bytes` to `out` before `until`. Chunks are at most `PIPE_BUF`, so once poll reports the
/// pipe writable each write fits without blocking.
fn write_until(
    out: &mut (impl Write + AsRawFd),
    mut bytes: &[u8],
    until: Instant,
) -> Result<(), String> {
    const PIPE_BUF: usize = 4096;
    while !bytes.is_empty() {
        wait_ready(out.as_raw_fd(), POLLOUT, until)?;
        let chunk = &bytes[..bytes.len().min(PIPE_BUF)];
        match out.write(chunk) {
            Ok(0) => return Err("helper write failed: wrote zero bytes".to_owned()),
            Ok(n) => bytes = &bytes[n..],
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(format!("helper write failed: {error}")),
        }
    }
    Ok(())
}

/// Writes one length-prefixed message to the child before `until`, as `write_message` does.
fn write_frame_until(
    out: &mut (impl Write + AsRawFd),
    body: &[u8],
    until: Instant,
) -> Result<(), String> {
    let len = u32::try_from(body.len()).map_err(|_| "helper message is too large".to_owned())?;
    write_until(out, &len.to_le_bytes(), until)?;
    write_until(out, body, until)
}

impl Drop for RemoteGpu {
    fn drop(&mut self) {
        // The driver lives only in the child, so killing it is what frees the device memory. A child
        // stuck in uninterruptible sleep ignores the kill until the kernel releases it, so the drop
        // waits only a short bounded time and then hands the child to a detached reaper thread.
        let Some(mut child) = self.child.take() else {
            return;
        };
        let _ = child.kill();
        let exited = child_wait::wait_until(
            &mut child,
            REAP_WAIT_LIMIT,
            REAP_FIRST_PAUSE,
            REAP_MAX_PAUSE,
        );
        if matches!(exited, Ok(Some(_))) {
            return;
        }
        // A failed reaper spawn drops the child unreaped; that leaves at most one zombie, never a hang.
        let _ = child_wait::reap_on_thread(child, "flamewm-gpu-reap".to_owned());
    }
}

impl GpuPixels for RemoteGpu {
    fn kind(&self) -> RenderBackend {
        RenderBackend::OpenGl
    }

    fn device(&self) -> &str {
        &self.device
    }
}

impl PixelBackend for RemoteGpu {
    fn blur_rgba(
        &mut self,
        pixels: &mut [u8],
        width: u32,
        height: u32,
        radius: f32,
    ) -> Result<(), String> {
        self.paint_batch(pixels, width, height, &[PixelOp::Blur { radius }])
    }

    fn fill_rounded_rect(
        &mut self,
        pixels: &mut [u8],
        width: u32,
        height: u32,
        outer: RoundedRect,
        hole: Option<RoundedRect>,
        color: [u8; 4],
    ) -> Result<(), String> {
        self.paint_batch(
            pixels,
            width,
            height,
            &[PixelOp::FillRoundedRect { outer, hole, color }],
        )
    }

    fn paint_batch(
        &mut self,
        pixels: &mut [u8],
        width: u32,
        height: u32,
        ops: &[PixelOp<'_>],
    ) -> Result<(), String> {
        self.request.clear();
        encode_request_into(&mut self.request, width, height, pixels, ops)?;
        // A frame reply is the tag byte plus one frame; an error reply is always shorter.
        self.exchange(pixels.len() + 1)?;
        let frame = reply_payload(&self.reply)?;
        if frame.len() != pixels.len() {
            return Err("helper returned a frame of the wrong size".to_owned());
        }
        pixels.copy_from_slice(frame);
        Ok(())
    }
}

/// Entry point of the `flamewm-gpu-helper` binary: serves requests on stdin and stdout until the
/// parent closes stdin. The device is opened once, before the first request.
pub fn serve_gpu_helper() -> Result<(), String> {
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let mut gpu = match gles::GpuBlur::new() {
        Ok(gpu) => gpu,
        Err(error) => {
            // The first reply carries the failure reason; returning Ok exits this helper cleanly so
            // no child abort reaches the parent. The parent degrades to CPU.
            write_message(&mut output, &reply_error(&error))?;
            eprintln!("flamewm-gpu-helper: GL init failed: {error}");
            return Ok(());
        }
    };
    // One request buffer and one reply buffer for the life of the helper: the reply payload is
    // painted in place, so no second full-frame scratch buffer is retained. Capacity is reused
    // instead of allocating a whole frame per call.
    let mut body = Vec::new();
    let mut reply = reply_ok(gpu.device().as_bytes());
    write_message(&mut output, &reply)?;
    loop {
        // A closed or broken stdin means the parent is gone or dropped the slot: exit cleanly.
        if read_message(&mut input, &mut body).is_err() {
            return Ok(());
        }
        reply.clear();
        match serve_one(&mut gpu, &body, &mut reply) {
            Ok(()) => {}
            Err(error) => {
                reply.push(1);
                reply.extend_from_slice(error.as_bytes());
            }
        }
        write_message(&mut output, &reply)?;
    }
}

/// Runs one decoded request: the reply payload is painted in place, so the helper keeps one
/// frame-sized buffer instead of a separate staging frame. On error the reply carries the reason.
fn serve_one(gpu: &mut gles::GpuBlur, body: &[u8], reply: &mut Vec<u8>) -> Result<(), String> {
    let request = decode_request(body)?;
    reply.clear();
    reply.push(0);
    reply.extend_from_slice(request.frame);
    if let Err(error) =
        gpu.paint_batch(&mut reply[1..], request.width, request.height, &request.ops)
    {
        reply.clear();
        reply.push(1);
        reply.extend_from_slice(error.as_bytes());
    }
    Ok(())
}

/// `FLAMEWM_GPU_HELPER` overrides the path; otherwise the helper sits next to this binary.
fn helper_path() -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os(ENV_HELPER) {
        return Ok(path.into());
    }
    let sibling = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(HELPER_NAME)));
    match sibling {
        Some(path) if path.exists() => Ok(path),
        _ => Err(format!("{HELPER_NAME} not found next to this binary")),
    }
}

fn io_error(context: &'static str) -> impl Fn(io::Error) -> String {
    move |error| format!("{context}: {error}")
}

fn write_message(out: &mut impl Write, body: &[u8]) -> Result<(), String> {
    let len = u32::try_from(body.len()).map_err(|_| "helper message is too large".to_owned())?;
    out.write_all(&len.to_le_bytes())
        .and_then(|()| out.write_all(body))
        .and_then(|()| out.flush())
        .map_err(io_error("helper write failed"))
}

fn read_message(input: &mut impl Read, body: &mut Vec<u8>) -> Result<(), String> {
    let mut len = [0_u8; 4];
    input
        .read_exact(&mut len)
        .map_err(io_error("helper read failed"))?;
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX_HELPER_MESSAGE {
        return Err(format!("helper message is too large: {len} bytes"));
    }
    // `read_exact` fills every byte or fails, so no clear and no zero-fill of the existing bytes.
    body.resize(len, 0);
    input
        .read_exact(body.as_mut_slice())
        .map_err(io_error("helper read failed"))
}

fn reply_ok(payload: &[u8]) -> Vec<u8> {
    let mut reply = Vec::with_capacity(payload.len() + 1);
    reply.push(0);
    reply.extend_from_slice(payload);
    reply
}

fn reply_error(text: &str) -> Vec<u8> {
    let mut reply = vec![1];
    reply.extend_from_slice(text.as_bytes());
    reply
}

/// The frame or device text of a reply body, borrowed from `body`.
fn reply_payload(body: &[u8]) -> Result<&[u8], String> {
    match body.split_first() {
        Some((0, payload)) => Ok(payload),
        Some((_, text)) => Err(String::from_utf8_lossy(text).into_owned()),
        None => Err("empty helper reply".to_owned()),
    }
}

#[cfg(test)]
fn parse_reply(body: &[u8]) -> Result<Vec<u8>, String> {
    reply_payload(body).map(<[u8]>::to_vec)
}

fn put_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_i32(out: &mut Vec<u8>, value: i32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_f32(out: &mut Vec<u8>, value: f32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_bytes(out: &mut Vec<u8>, bytes: &[u8]) -> Result<(), String> {
    put_u32(
        out,
        u32::try_from(bytes.len()).map_err(|_| "helper payload is too large".to_owned())?,
    );
    out.extend_from_slice(bytes);
    Ok(())
}

fn put_rect(out: &mut Vec<u8>, rect: RoundedRect) {
    put_i32(out, rect.x);
    put_i32(out, rect.y);
    put_u32(out, rect.width);
    put_u32(out, rect.height);
    put_u32(out, rect.radius);
}

fn put_opt_rect(out: &mut Vec<u8>, rect: Option<RoundedRect>) {
    match rect {
        Some(rect) => {
            out.push(1);
            put_rect(out, rect);
        }
        None => out.push(0),
    }
}

type BoxRect = (i32, i32, u32, u32);

fn put_box(out: &mut Vec<u8>, rect: BoxRect) {
    put_i32(out, rect.0);
    put_i32(out, rect.1);
    put_u32(out, rect.2);
    put_u32(out, rect.3);
}

fn encode_request_into(
    out: &mut Vec<u8>,
    width: u32,
    height: u32,
    frame: &[u8],
    ops: &[PixelOp<'_>],
) -> Result<(), String> {
    put_u32(out, width);
    put_u32(out, height);
    put_bytes(out, frame)?;
    put_u32(
        out,
        u32::try_from(ops.len()).map_err(|_| "too many helper ops".to_owned())?,
    );
    for op in ops {
        match *op {
            PixelOp::FillRoundedRect { outer, hole, color } => {
                out.push(TAG_FILL);
                put_rect(out, outer);
                put_opt_rect(out, hole);
                out.extend_from_slice(&color);
            }
            PixelOp::Blur { radius } => {
                out.push(TAG_BLUR);
                put_f32(out, radius);
            }
            PixelOp::BlendMask {
                x,
                y,
                width,
                height,
                mask,
                color,
            } => {
                out.push(TAG_MASK);
                put_i32(out, x);
                put_i32(out, y);
                put_u32(out, width);
                put_u32(out, height);
                put_bytes(out, mask)?;
                out.extend_from_slice(&color);
            }
            PixelOp::BlendImage {
                x,
                y,
                width,
                height,
                rgba,
            } => {
                out.push(TAG_IMAGE);
                put_i32(out, x);
                put_i32(out, y);
                put_u32(out, width);
                put_u32(out, height);
                put_bytes(out, rgba)?;
            }
            PixelOp::BackdropBlur {
                clip,
                node,
                corner,
                radius,
            } => {
                out.push(TAG_BACKDROP);
                put_box(out, clip);
                put_box(out, node);
                put_u32(out, corner);
                put_f32(out, radius);
            }
            PixelOp::FillRoundedRectClipped {
                outer,
                hole,
                color,
                clip,
            } => {
                out.push(TAG_FILL_CLIPPED);
                put_rect(out, outer);
                put_opt_rect(out, hole);
                out.extend_from_slice(&color);
                put_box(out, clip);
            }
        }
    }
    Ok(())
}

/// Test-only allocating wrapper around [`encode_request_into`].
#[cfg(test)]
fn encode_request(
    width: u32,
    height: u32,
    frame: &[u8],
    ops: &[PixelOp<'_>],
) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(frame.len() + 64);
    encode_request_into(&mut out, width, height, frame, ops)?;
    Ok(out)
}

struct Reader<'a> {
    bytes: &'a [u8],
}

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8], String> {
        if self.bytes.len() < count {
            return Err("truncated helper request".to_owned());
        }
        let (head, tail) = self.bytes.split_at(count);
        self.bytes = tail;
        Ok(head)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], String> {
        self.take(N)?
            .try_into()
            .map_err(|_| "truncated helper request".to_owned())
    }

    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.array::<1>()?[0])
    }

    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    fn i32(&mut self) -> Result<i32, String> {
        Ok(i32::from_le_bytes(self.array()?))
    }

    fn f32(&mut self) -> Result<f32, String> {
        Ok(f32::from_le_bytes(self.array()?))
    }

    fn bytes(&mut self) -> Result<&'a [u8], String> {
        let count = self.u32()? as usize;
        self.take(count)
    }

    fn rect(&mut self) -> Result<RoundedRect, String> {
        Ok(RoundedRect {
            x: self.i32()?,
            y: self.i32()?,
            width: self.u32()?,
            height: self.u32()?,
            radius: self.u32()?,
        })
    }

    fn opt_rect(&mut self) -> Result<Option<RoundedRect>, String> {
        match self.u8()? {
            0 => Ok(None),
            1 => Ok(Some(self.rect()?)),
            _ => Err("invalid helper hole flag".to_owned()),
        }
    }

    fn box_rect(&mut self) -> Result<BoxRect, String> {
        Ok((self.i32()?, self.i32()?, self.u32()?, self.u32()?))
    }

    fn op(&mut self) -> Result<PixelOp<'a>, String> {
        Ok(match self.u8()? {
            TAG_FILL => PixelOp::FillRoundedRect {
                outer: self.rect()?,
                hole: self.opt_rect()?,
                color: self.array()?,
            },
            TAG_BLUR => PixelOp::Blur {
                radius: self.f32()?,
            },
            TAG_MASK => PixelOp::BlendMask {
                x: self.i32()?,
                y: self.i32()?,
                width: self.u32()?,
                height: self.u32()?,
                mask: self.bytes()?,
                color: self.array()?,
            },
            TAG_IMAGE => PixelOp::BlendImage {
                x: self.i32()?,
                y: self.i32()?,
                width: self.u32()?,
                height: self.u32()?,
                rgba: self.bytes()?,
            },
            TAG_BACKDROP => PixelOp::BackdropBlur {
                clip: self.box_rect()?,
                node: self.box_rect()?,
                corner: self.u32()?,
                radius: self.f32()?,
            },
            TAG_FILL_CLIPPED => PixelOp::FillRoundedRectClipped {
                outer: self.rect()?,
                hole: self.opt_rect()?,
                color: self.array()?,
                clip: self.box_rect()?,
            },
            _ => return Err("unknown helper op".to_owned()),
        })
    }
}

struct Request<'a> {
    width: u32,
    height: u32,
    frame: &'a [u8],
    ops: Vec<PixelOp<'a>>,
}

fn decode_request(body: &[u8]) -> Result<Request<'_>, String> {
    let mut reader = Reader { bytes: body };
    let width = reader.u32()?;
    let height = reader.u32()?;
    let frame = reader.bytes()?;
    let count = reader.u32()?;
    let mut ops = Vec::new();
    for _ in 0..count {
        ops.push(reader.op()?);
    }
    Ok(Request {
        width,
        height,
        frame,
        ops,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mesa_is_forced_only_when_installed_and_the_user_chose_no_vendor() {
        assert_eq!(mesa_vendor_override(false, true), Some(MESA_EGL_VENDOR));
        assert_eq!(mesa_vendor_override(true, true), None);
        assert_eq!(mesa_vendor_override(false, false), None);
    }

    #[test]
    fn request_round_trips_every_op_variant() {
        let frame = vec![7_u8; 16];
        let mask = vec![9_u8; 4];
        let rgba = vec![1_u8; 16];
        let rect = RoundedRect {
            x: 1,
            y: 2,
            width: 3,
            height: 4,
            radius: 5,
        };
        let ops = [
            PixelOp::FillRoundedRect {
                outer: rect,
                hole: Some(rect),
                color: [1, 2, 3, 4],
            },
            PixelOp::Blur { radius: 2.5 },
            PixelOp::BlendMask {
                x: -1,
                y: 2,
                width: 2,
                height: 2,
                mask: &mask,
                color: [9, 8, 7, 6],
            },
            PixelOp::BlendImage {
                x: 0,
                y: 0,
                width: 2,
                height: 2,
                rgba: &rgba,
            },
            PixelOp::BackdropBlur {
                clip: (0, 0, 4, 4),
                node: (1, 1, 2, 2),
                corner: 3,
                radius: 4.0,
            },
            PixelOp::FillRoundedRectClipped {
                outer: rect,
                hole: None,
                color: [5, 5, 5, 5],
                clip: (1, 1, 2, 2),
            },
        ];
        let body = encode_request(2, 2, &frame, &ops).unwrap();
        let request = decode_request(&body).unwrap();
        assert_eq!((request.width, request.height), (2, 2));
        assert_eq!(request.frame, &frame[..]);
        assert_eq!(format!("{:?}", request.ops), format!("{ops:?}"));
    }

    #[test]
    fn truncated_request_is_an_error() {
        let body = encode_request(1, 1, &[0; 4], &[PixelOp::Blur { radius: 1.0 }]).unwrap();
        assert!(decode_request(&body[..body.len() - 1]).is_err());
    }

    #[test]
    fn replies_carry_payload_or_error_text() {
        assert_eq!(parse_reply(&reply_ok(b"ok")).unwrap(), b"ok");
        assert_eq!(parse_reply(&reply_error("boom")), Err("boom".to_owned()));
    }

    #[test]
    fn messages_round_trip_through_the_length_prefix() {
        let mut wire = Vec::new();
        write_message(&mut wire, b"hello").unwrap();
        let mut body = Vec::new();
        read_message(&mut wire.as_slice(), &mut body).unwrap();
        assert_eq!(body, b"hello");
        // The retained buffer is reused, not regrown, for a message of the same size.
        let capacity = body.capacity();
        read_message(&mut wire.as_slice(), &mut body).unwrap();
        assert_eq!(body, b"hello");
        assert_eq!(body.capacity(), capacity);
    }

    #[test]
    fn silent_peer_hits_the_deadline_without_a_helper_thread() {
        // The writer stays open, so the reader sees silence, not end of file.
        let (mut reader, _writer) = io::pipe().unwrap();
        let mut len = [0_u8; 4];
        let until = Instant::now() + Duration::from_millis(30);
        assert_eq!(
            read_until(&mut reader, &mut len, until),
            Err(REPLY_TIMEOUT.to_owned())
        );
    }

    #[test]
    fn frames_written_under_a_deadline_read_back_through_a_pipe() {
        let (mut reader, mut writer) = io::pipe().unwrap();
        let until = Instant::now() + Duration::from_secs(1);
        write_frame_until(&mut writer, b"frame", until).unwrap();
        let mut len = [0_u8; 4];
        read_until(&mut reader, &mut len, until).unwrap();
        let mut body = vec![0_u8; u32::from_le_bytes(len) as usize];
        read_until(&mut reader, &mut body, until).unwrap();
        assert_eq!(body, b"frame");
    }

    fn spawn_piped(program: &str, args: &[&str]) -> Child {
        Command::new(program)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap()
    }

    #[test]
    fn exchange_reads_back_the_reply_of_an_echoing_child() {
        // `cat` echoes the length prefix and the body, so the reply is the body itself.
        let mut child = spawn_piped("cat", &[]);
        let mut stdin = child.stdin.take().unwrap();
        let mut stdout = child.stdout.take().unwrap();
        let mut reply = Vec::new();
        let outcome = pipe_exchange_with_deadline(
            Some(&mut child),
            Some((&mut stdin, b"exchange")),
            &mut stdout,
            &mut reply,
            64,
            Duration::from_secs(5),
        );
        let _ = child.kill();
        let _ = child.wait();
        outcome.unwrap();
        assert_eq!(reply, b"exchange");
    }

    #[test]
    fn reply_longer_than_the_cap_is_rejected_before_it_is_sized() {
        let mut child = spawn_piped("cat", &[]);
        let mut stdin = child.stdin.take().unwrap();
        let mut stdout = child.stdout.take().unwrap();
        let mut reply = Vec::new();
        let outcome = pipe_exchange_with_deadline(
            Some(&mut child),
            Some((&mut stdin, b"exchange")),
            &mut stdout,
            &mut reply,
            4,
            Duration::from_secs(5),
        );
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(
            outcome,
            Err("helper reply is too large: 8 bytes".to_owned())
        );
        assert!(reply.is_empty());
    }

    #[test]
    fn silent_child_misses_the_deadline_and_is_killed() {
        let mut child = spawn_piped("sleep", &["30"]);
        let mut stdin = child.stdin.take().unwrap();
        let mut stdout = child.stdout.take().unwrap();
        let mut reply = Vec::new();
        let started = Instant::now();
        let outcome = pipe_exchange_with_deadline(
            Some(&mut child),
            Some((&mut stdin, b"ping")),
            &mut stdout,
            &mut reply,
            64,
            Duration::from_millis(100),
        );
        assert_eq!(outcome, Err(REPLY_TIMEOUT.to_owned()));
        assert!(started.elapsed() < Duration::from_secs(10));
        // A timed-out child is killed, so it exits by signal rather than by its own sleep.
        assert!(!child.wait().unwrap().success());
    }

    #[test]
    fn child_that_exits_without_replying_is_an_end_of_file_error() {
        let mut child = spawn_piped("true", &[]);
        let mut stdout = child.stdout.take().unwrap();
        let mut reply = Vec::new();
        let outcome = pipe_exchange_with_deadline(
            Some(&mut child),
            None,
            &mut stdout,
            &mut reply,
            64,
            Duration::from_secs(5),
        );
        let _ = child.wait();
        assert_eq!(
            outcome,
            Err("helper read failed: unexpected end of file".to_owned())
        );
    }
}
