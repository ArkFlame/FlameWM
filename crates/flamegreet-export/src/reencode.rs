//! Decoding and re-encoding never happen in this process. The image bytes go to a child started
//! through `systemd-run` with `DynamicUser`, no network, a memory cap, and a runtime cap. Its PNG
//! output comes back over a pipe and is checked by `pixels::check_output` before anything is written.

use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};

use crate::pixels;
use crate::{ExportError, refuse};

/// Turns untrusted image bytes into a PNG that fits `max_w` x `max_h` and carries no metadata.
pub trait Reencoder {
    fn to_png(&self, source: &[u8], max_w: u32, max_h: u32) -> Result<Vec<u8>, ExportError>;
}

/// Runs `decoder` (argv: `max_w`, `max_h`; stdin: source; stdout: PNG) inside a transient unit.
pub struct SandboxedReencoder {
    pub decoder: PathBuf,
}

const SANDBOX_PROPERTIES: [&str; 10] = [
    "DynamicUser=yes",
    "MemoryMax=256M",
    "CPUQuota=50%",
    "RestrictAddressFamilies=none",
    "PrivateNetwork=yes",
    "ProtectSystem=strict",
    "ProtectHome=yes",
    "NoNewPrivileges=yes",
    "SystemCallFilter=@system-service",
    "RuntimeMaxSec=60",
];

impl Reencoder for SandboxedReencoder {
    fn to_png(&self, source: &[u8], max_w: u32, max_h: u32) -> Result<Vec<u8>, ExportError> {
        let mut cmd = Command::new("systemd-run");
        cmd.arg("--pipe").arg("--wait");
        for property in SANDBOX_PROPERTIES {
            cmd.arg("-p").arg(property);
        }
        cmd.arg(&self.decoder)
            .arg(max_w.to_string())
            .arg(max_h.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = cmd.spawn()?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("no child stdin"))?;
        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("no child stdout"))?;

        let limit = pixels::MAX_OUTPUT_BYTES;
        // Write on a second thread so a child that writes a lot before reading cannot deadlock us.
        let (out, read, written) = std::thread::scope(|scope| {
            let writer = scope.spawn(move || stdin.write_all(source));
            let mut out = Vec::new();
            let read = (&mut stdout).take(limit + 1).read_to_end(&mut out);
            if out.len() as u64 > limit {
                // Stop the child; otherwise it could block forever on a full pipe.
                let _ = child.kill();
            }
            (out, read, writer.join())
        });
        let status = child.wait()?;
        read?;
        if out.len() as u64 > limit {
            return refuse("decoder output is too large");
        }
        let written = written.map_err(|_| ExportError::Refused("pipe thread panicked".into()))?;
        if !status.success() {
            return refuse("sandboxed decoder failed");
        }
        written?;
        Ok(out)
    }
}
