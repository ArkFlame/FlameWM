//! Keeps the filter chain loaded in the `PipeWire` server while the equalizer is on.
//!
//! A module loaded by a client is destroyed when that client disconnects; this was checked on
//! `PipeWire` 1.6.8 in an isolated session. The chain therefore lives in a `pw-cli` process owned by
//! [`Owner`]. Dropping the owner kills it, which removes the chain. `setpriv --pdeathsig` makes the
//! kernel kill `pw-cli` if the window manager dies, so the chain cannot outlive it silently.
//!
//! Construct an `Owner` on a thread that lives as long as the equalizer (the main thread): the
//! parent-death signal follows the thread that spawned the child.

use std::io::{self, Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use crate::graph::SINK_NODE_NAME;

/// A running `pw-cli` that holds one filter-chain module.
#[derive(Debug)]
pub struct Owner {
    child: Child,
    stdin: ChildStdin,
    /// Set by the reader thread once `pw-cli`'s output ends, which is when the process exits.
    ended: Arc<AtomicBool>,
}

impl Owner {
    /// Starts `pw-cli` and loads the filter chain described by `args` (see `graph`).
    ///
    /// `on_exit` runs on a helper thread once the process's output ends, which is when it exits (or is
    /// killed by [`Drop`]). The caller uses it to check the process when it next runs, instead of
    /// polling for the exit on a timer.
    pub fn start(args: &str, on_exit: impl FnOnce() + Send + 'static) -> io::Result<Self> {
        let mut child = Command::new("setpriv")
            .args(["--pdeathsig", "TERM", "--", "pw-cli"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::other("pw-cli stdin or stdout unavailable"));
        };
        let ended = Arc::new(AtomicBool::new(false));
        let reader_ended = Arc::clone(&ended);
        let spawned = thread::Builder::new()
            .name("equalizer-owner".to_owned())
            .spawn(move || {
                drain_until_end(stdout, || {
                    reader_ended.store(true, Ordering::Release);
                    on_exit();
                });
            });
        if let Err(error) = spawned {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
        let line = format!("load-module libpipewire-module-filter-chain {args}");
        if let Err(error) = writeln!(stdin, "{line}").and_then(|()| stdin.flush()) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
        Ok(Self {
            child,
            stdin,
            ended,
        })
    }

    /// Changes the running chain's controls (see `graph::filter_chain_params`). The sink and the
    /// streams on it stay as they are, so playback is not interrupted.
    pub fn set_params(&mut self, params: &str) -> io::Result<()> {
        writeln!(self.stdin, "set-param {SINK_NODE_NAME} Props {params}")?;
        self.stdin.flush()
    }

    /// Process id of the `pw-cli` holding the chain.
    #[must_use]
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// Whether the `pw-cli` process has exited, for example because `PipeWire` went away. A process
    /// that cannot be queried counts as exited, so the caller restarts it rather than trusting it.
    /// Cheap: it reads a flag the reader thread sets, and asks the kernel only if that is not set.
    pub fn has_exited(&mut self) -> bool {
        self.ended.load(Ordering::Acquire) || !matches!(self.child.try_wait(), Ok(None))
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Reads `reader` until it ends, discarding what it reads, then calls `on_end`. Reading keeps the
/// pipe from filling, and the end of the output is the process exit, so no timer is needed to see it.
fn drain_until_end(mut reader: impl Read, on_end: impl FnOnce()) {
    let mut buffer = [0_u8; 512];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    on_end();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_is_reported_once_the_output_ends() {
        let output = vec![b'x'; 5000];
        let mut ended = false;
        drain_until_end(output.as_slice(), || ended = true);
        assert!(ended, "the end of the output is the exit notification");
    }
}
