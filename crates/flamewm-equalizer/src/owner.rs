//! Keeps the filter chain loaded in the `PipeWire` server while the equalizer is on.
//!
//! A module loaded by a client is destroyed when that client disconnects; this was checked on
//! `PipeWire` 1.6.8 in an isolated session. The chain therefore lives in a `pw-cli` process owned by
//! [`Owner`]. Dropping the owner kills it, which removes the chain. `setpriv --pdeathsig` makes the
//! kernel kill `pw-cli` if the window manager dies, so the chain cannot outlive it silently.
//!
//! Construct an `Owner` on a thread that lives as long as the equalizer (the main thread): the
//! parent-death signal follows the thread that spawned the child.

use std::io::{self, Write};
use std::process::{Child, ChildStdin, Command, Stdio};

use crate::graph::SINK_NODE_NAME;

/// A running `pw-cli` that holds one filter-chain module.
#[derive(Debug)]
pub struct Owner {
    child: Child,
    stdin: ChildStdin,
}

impl Owner {
    /// Starts `pw-cli` and loads the filter chain described by `args` (see `graph`).
    pub fn start(args: &str) -> io::Result<Self> {
        let mut child = Command::new("setpriv")
            .args(["--pdeathsig", "TERM", "--", "pw-cli"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let Some(mut stdin) = child.stdin.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::other("pw-cli stdin unavailable"));
        };
        let line = format!("load-module libpipewire-module-filter-chain {args}");
        if let Err(error) = writeln!(stdin, "{line}").and_then(|()| stdin.flush()) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
        Ok(Self { child, stdin })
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
    pub fn has_exited(&mut self) -> bool {
        !matches!(self.child.try_wait(), Ok(None))
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
