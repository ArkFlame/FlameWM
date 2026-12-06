//! Native-abort forensics. The release profile is `panic=abort` and stripped, and a SIGABRT raised
//! inside Mesa, libgbm or glibc (heap corruption, a failed assert in a driver) bypasses the Rust
//! panic hook, so the session used to end with only `exit=134` and no stack. This installs handlers
//! for the fatal signals that append the signal name and a raw glibc backtrace (addresses plus
//! `module(+offset)` for shared objects, which resolves offline with `addr2line`/`eu-addr2line`) to
//! the session log, then re-raise with the default action so the exit status and core behaviour are
//! unchanged. Everything in the handler is async-signal-safe except `backtrace`, which is warmed up
//! at install time so it does not allocate or load libgcc inside the handler.
#![allow(unsafe_code)]

use std::ffi::{CString, c_char, c_int, c_void};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::atomic::{AtomicI32, Ordering};

unsafe extern "C" {
    fn signal(signum: c_int, handler: usize) -> usize;
    fn raise(signum: c_int) -> c_int;
    fn open(path: *const c_char, flags: c_int, mode: c_int) -> c_int;
    fn write(fd: c_int, buf: *const c_void, count: usize) -> isize;
    fn backtrace(buffer: *mut *mut c_void, size: c_int) -> c_int;
    fn backtrace_symbols_fd(buffer: *const *mut c_void, size: c_int, fd: c_int);
}

const O_WRONLY: c_int = 1;
const O_APPEND: c_int = 0o2000;
const O_CREAT: c_int = 0o100;
const O_CLOEXEC: c_int = 0o2000000;
const SIG_DFL: usize = 0;
const SIGNALS: [(c_int, &[u8]); 5] = [
    (4, b"SIGILL"),
    (6, b"SIGABRT"),
    (7, b"SIGBUS"),
    (8, b"SIGFPE"),
    (11, b"SIGSEGV"),
];

static LOG_FD: AtomicI32 = AtomicI32::new(-1);

extern "C" fn on_fatal(signum: c_int) {
    let fd = LOG_FD.load(Ordering::Relaxed);
    let target = if fd >= 0 { fd } else { 2 };
    let mut name: &[u8] = b"fatal signal";
    for (number, label) in SIGNALS {
        if number == signum {
            name = label;
        }
    }
    let mut frames = [std::ptr::null_mut::<c_void>(); 64];
    // SAFETY: plain libc calls on a stack buffer and a descriptor opened at install time.
    unsafe {
        for part in [
            &b"\nflamewm-wayland: FATAL "[..],
            name,
            b" backtrace (raw, resolve offline):\n",
        ] {
            write(target, part.as_ptr().cast(), part.len());
        }
        let count = backtrace(frames.as_mut_ptr(), 64);
        backtrace_symbols_fd(frames.as_ptr(), count, target);
        signal(signum, SIG_DFL);
        raise(signum);
    }
}

/// Installs the handlers once, appending to `log`. Failure to open the log only means the trace
/// goes to stderr; it never prevents startup.
pub fn install(log: &Path) {
    if let Some(parent) = log.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(path) = CString::new(log.as_os_str().as_bytes()) {
        // SAFETY: valid NUL-terminated path; the descriptor is kept for the process lifetime.
        let fd = unsafe {
            open(
                path.as_ptr(),
                O_WRONLY | O_APPEND | O_CREAT | O_CLOEXEC,
                0o600,
            )
        };
        LOG_FD.store(fd, Ordering::Relaxed);
    }
    let mut warm = [std::ptr::null_mut::<c_void>(); 4];
    // SAFETY: warms libgcc's unwinder so the handler never has to load it.
    unsafe {
        backtrace(warm.as_mut_ptr(), 4);
        for (number, _) in SIGNALS {
            signal(number, on_fatal as extern "C" fn(c_int) as usize);
        }
    }
}
