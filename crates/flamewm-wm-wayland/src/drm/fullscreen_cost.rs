//! Compositor cost per composed frame while a fullscreen window is active, one log line per 10 s:
//! `FLAMEWM-HEALTH fullscreen ...`. CPU is this process's CPU time (all threads, commits and input
//! included; `XWayland` and the game are other processes) divided by the frames queued. GPU is the
//! elapsed time of the draw pass from `GL_EXT_disjoint_timer_query`, read back without waiting; on a
//! time-sliced GPU it can include preemption by the game.

use std::borrow::BorrowMut;
use std::time::{Duration, Instant};

use rustix::time::{ClockId, clock_gettime};
use smithay::backend::renderer::gles::{GlesRenderer, ffi};
use smithay::backend::renderer::glow::GlowRenderer;

const WINDOW: Duration = Duration::from_secs(10);
/// `GL_TIME_ELAPSED_EXT`; smithay's bindings do not generate the extension.
const TIME_ELAPSED: u32 = 0x88BF;
/// Queries in flight. A result that is still pending when its slot comes round skips one sample.
const SLOTS: usize = 4;

#[derive(Default)]
struct Window {
    started: Option<Instant>,
    cpu: Duration,
    frames: u64,
    gpu_ns: u64,
    gpu_max_ns: u64,
    gpu_samples: u64,
}

#[derive(Default)]
enum Queries {
    #[default]
    Untried,
    Unsupported,
    Ready {
        ids: [u32; SLOTS],
        pending: [bool; SLOTS],
        next: usize,
    },
}

#[derive(Default)]
pub(super) struct FullscreenCost {
    window: Window,
    /// Process CPU time at the last paint, only while that paint saw a fullscreen window.
    last_cpu: Option<Duration>,
    queries: Queries,
    open: bool,
}

fn process_cpu() -> Duration {
    let time = clock_gettime(ClockId::ProcessCPUTime);
    Duration::new(
        u64::try_from(time.tv_sec).unwrap_or(0),
        u32::try_from(time.tv_nsec).unwrap_or(0),
    )
}

fn line(window: &Window, span: Duration) -> String {
    let frames = window.frames.max(1) as f64;
    let gpu = if window.gpu_samples == 0 {
        "gpu_ms_avg=na gpu_ms_max=na".to_owned()
    } else {
        format!(
            "gpu_ms_avg={:.3} gpu_ms_max={:.3}",
            window.gpu_ns as f64 / window.gpu_samples as f64 / 1e6,
            window.gpu_max_ns as f64 / 1e6
        )
    };
    format!(
        "FLAMEWM-HEALTH fullscreen window_s={:.1} frames={} cpu_ms_per_frame={:.3} cpu_pct={:.2} {gpu} gpu_samples={}",
        span.as_secs_f64(),
        window.frames,
        window.cpu.as_secs_f64() * 1e3 / frames,
        window.cpu.as_secs_f64() * 100.0 / span.as_secs_f64().max(f64::EPSILON),
        window.gpu_samples,
    )
}

impl FullscreenCost {
    /// Called before the draw pass of a paint. Accounts the CPU time since the last fullscreen paint,
    /// emits a due window, and opens a GPU query while a fullscreen window is active.
    pub(super) fn begin(&mut self, renderer: &mut GlowRenderer, active: bool) {
        if !active {
            if self.last_cpu.take().is_some() {
                self.flush(Instant::now());
            }
            return;
        }
        let now = Instant::now();
        let cpu = process_cpu();
        if let Some(last) = self.last_cpu.replace(cpu) {
            self.window.cpu += cpu.saturating_sub(last);
        }
        if let Some(started) = self.window.started
            && now.saturating_duration_since(started) >= WINDOW
        {
            self.flush(now);
        }
        self.window.started.get_or_insert(now);
        self.open = self.begin_query(renderer);
    }

    /// Called after the draw pass; `frames` is the number of outputs that queued a frame.
    pub(super) fn end(&mut self, renderer: &mut GlowRenderer, frames: usize) {
        if self.last_cpu.is_some() {
            self.window.frames += frames as u64;
        }
        if std::mem::take(&mut self.open) {
            end_query(renderer);
        }
    }

    fn flush(&mut self, now: Instant) {
        let window = std::mem::take(&mut self.window);
        if let Some(started) = window.started
            && window.frames > 0
        {
            flamewm_api::diag_eprintln!(
                "{}",
                line(&window, now.saturating_duration_since(started))
            );
        }
    }

    #[allow(unsafe_code)] // Core GLES 3 query calls on the renderer's own current context.
    fn begin_query(&mut self, renderer: &mut GlowRenderer) -> bool {
        let gles: &mut GlesRenderer = renderer.borrow_mut();
        let Self {
            queries, window, ..
        } = self;
        gles.with_context(|gl| {
            if matches!(queries, Queries::Untried) {
                *queries = create_queries(gl);
            }
            let Queries::Ready { ids, pending, next } = queries else {
                return false;
            };
            // SAFETY: the ids come from `GenQueries` on this context and every pointer is a live local.
            unsafe {
                for (id, waiting) in ids.iter().zip(pending.iter_mut()) {
                    if !*waiting {
                        continue;
                    }
                    let mut ready = 0;
                    gl.GetQueryObjectuiv(*id, ffi::QUERY_RESULT_AVAILABLE, &raw mut ready);
                    if ready == 0 {
                        continue;
                    }
                    let mut ns = 0;
                    gl.GetQueryObjectuiv(*id, ffi::QUERY_RESULT, &raw mut ns);
                    *waiting = false;
                    window.gpu_ns += u64::from(ns);
                    window.gpu_max_ns = window.gpu_max_ns.max(u64::from(ns));
                    window.gpu_samples += 1;
                }
                if pending[*next] {
                    return false;
                }
                gl.BeginQuery(TIME_ELAPSED, ids[*next]);
            }
            pending[*next] = true;
            *next = (*next + 1) % SLOTS;
            true
        })
        .unwrap_or(false)
    }
}

#[allow(unsafe_code)] // Ends the query `begin_query` opened on the same context.
fn end_query(renderer: &mut GlowRenderer) {
    let gles: &mut GlesRenderer = renderer.borrow_mut();
    // SAFETY: a `TIME_ELAPSED` query is active on this context.
    let _ = gles.with_context(|gl| unsafe { gl.EndQuery(TIME_ELAPSED) });
}

#[allow(unsafe_code)] // Version and extension probe, then query creation.
fn create_queries(gl: &ffi::Gles2) -> Queries {
    // SAFETY: plain state reads on a current context; `GetString` returns a static NUL-terminated
    // string or null, and `ids` holds `SLOTS` entries.
    unsafe {
        let mut major = 0;
        gl.GetIntegerv(ffi::MAJOR_VERSION, &raw mut major);
        if major < 3 {
            return Queries::Unsupported;
        }
        let extensions = gl.GetString(ffi::EXTENSIONS);
        if extensions.is_null()
            || !std::ffi::CStr::from_ptr(extensions.cast())
                .to_string_lossy()
                .split(' ')
                .any(|name| name == "GL_EXT_disjoint_timer_query")
        {
            return Queries::Unsupported;
        }
        let mut ids = [0; SLOTS];
        gl.GenQueries(SLOTS as i32, ids.as_mut_ptr());
        Queries::Ready {
            ids,
            pending: [false; SLOTS],
            next: 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Window, line};
    use std::time::Duration;

    #[test]
    fn line_reports_per_frame_cost() {
        let window = Window {
            cpu: Duration::from_millis(100),
            frames: 200,
            gpu_ns: 3_000_000,
            gpu_max_ns: 2_000_000,
            gpu_samples: 2,
            ..Window::default()
        };
        assert_eq!(
            line(&window, Duration::from_secs(10)),
            "FLAMEWM-HEALTH fullscreen window_s=10.0 frames=200 cpu_ms_per_frame=0.500 cpu_pct=1.00 gpu_ms_avg=1.500 gpu_ms_max=2.000 gpu_samples=2"
        );
    }
}
