use super::*;

/// Duplicate stdin + `O_NONBLOCK` on the dup. No unsafe: the std File
/// duplicate path (`try_clone`) keeps fd 0 stdio-owned while the clone
/// gets its own description flags via `set_nonblocking`.
pub(crate) fn stdin_nonblocking_dup() -> Result<std::fs::File, HostError> {
    let file = std::fs::File::open("/dev/stdin").map_err(HostError::Io)?;
    let flags = rustix::fs::fcntl_getfl(&file)
        .map_err(|error| HostError::Io(io::Error::from_raw_os_error(error.raw_os_error())))?;
    rustix::fs::fcntl_setfl(&file, flags | rustix::fs::OFlags::NONBLOCK)
        .map_err(|error| HostError::Io(io::Error::from_raw_os_error(error.raw_os_error())))?;
    Ok(file)
}

/// Shared parent-input state: partial line bytes + decoded queue live
/// behind one mutex shared by the stdin FD callback and the tick.
#[derive(Default)]
pub(crate) struct ParentInput {
    pub(crate) pending: Vec<u8>,
    pub(crate) queue: VecDeque<Command>,
    pub(crate) eof: bool,
}

/// Enqueue one decoded parent command, coalescing replaceable data with the
/// queue tail. Only `Weather` is replaceable: it carries the full feed state,
/// so an adjacent newer feed supersedes an older one with no observable loss.
/// `Open`/`Close`/`CloseSession`/`Shutdown` are ordered actions and are never
/// dropped or reordered; coalescing never crosses one of them, because an
/// action between two feeds may observe the snapshot the earlier feed set.
pub(crate) fn enqueue_command(queue: &mut VecDeque<Command>, command: Command) {
    if matches!(command, Command::Weather(_)) && matches!(queue.back(), Some(Command::Weather(_))) {
        queue.pop_back();
    }
    queue.push_back(command);
}

pub(crate) fn push_line(state: &mut ParentInput, line: &[u8]) {
    if line.len() > MAX_LINE_LEN {
        flamewm_api::diag_eprintln!("flamewm-quick-control: overlong command line dropped");
        return;
    }
    let text = String::from_utf8_lossy(line);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return;
    }
    match decode_line(trimmed) {
        Ok(command) => enqueue_command(&mut state.queue, command),
        Err(error) => flamewm_api::diag_eprintln!("flamewm-quick-control: bad command: {error}"),
    }
}

/// Locks the parent-input state. A poisoned lock still wraps a consistent queue: recovering it keeps
/// input and EOF flowing. Returning instead would stop reading the parent pipe, and the parent's
/// writes would then block once the pipe fills.
fn lock_parent(state: &Mutex<ParentInput>) -> std::sync::MutexGuard<'_, ParentInput> {
    state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Drain available bytes from the nonblocking parent FD: accumulate
/// partial lines, newline parses to queue, EOF (Ok(0)) shuts down.
pub(crate) fn drain_parent_fd(file: &mut std::fs::File, state: &Arc<Mutex<ParentInput>>) {
    let mut buf = [0u8; 4096];
    loop {
        match file.read(&mut buf) {
            Ok(0) => {
                lock_parent(state).eof = true;
                return;
            }
            Ok(n) => {
                let mut guard = lock_parent(state);
                let mut start = 0usize;
                while start < n {
                    if let Some(rel) = buf[start..n].iter().position(|b| *b == b'\n') {
                        let end = start + rel;
                        let mut line = core::mem::take(&mut guard.pending);
                        line.extend_from_slice(&buf[start..end]);
                        // Strip a trailing CR so CRLF parents stay total.
                        if line.last() == Some(&b'\r') {
                            line.pop();
                        }
                        push_line(&mut guard, &line);
                        start = end + 1;
                    } else {
                        guard.pending.extend_from_slice(&buf[start..n]);
                        if guard.pending.len() > MAX_LINE_LEN {
                            guard.pending.clear();
                            flamewm_api::diag_eprintln!(
                                "flamewm-quick-control: overlong command line dropped"
                            );
                        }
                        break;
                    }
                }
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => return,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => {
                lock_parent(state).eof = true;
                return;
            }
        }
    }
}

/// Packaged data root the desktop layer resolves the default wallpaper against.
pub(crate) static PACKAGED_ROOT: std::sync::OnceLock<std::path::PathBuf> =
    std::sync::OnceLock::new();

#[cfg(test)]
mod poison_tests {
    use super::{lock_parent, ParentInput};
    use std::sync::{Arc, Mutex};

    #[test]
    fn a_poisoned_parent_input_still_records_eof() {
        let state = Arc::new(Mutex::new(ParentInput::default()));
        let poisoner = Arc::clone(&state);
        let _ = std::thread::spawn(move || {
            let _held = poisoner.lock().unwrap();
            panic!("poison the parent input");
        })
        .join();
        assert!(state.is_poisoned());
        lock_parent(&state).eof = true;
        assert!(lock_parent(&state).eof);
    }
}
