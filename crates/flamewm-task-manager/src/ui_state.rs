//! UI-side state caches for the task-manager table: graph histories and formatted row cells.
//! These hold data only; the crate root owns the document calls and the sample/visibility wiring.
//! A repaint for a click, a key or a scroll reuses every cell whose value did not move.

use std::fmt::Write as _;
use std::sync::Arc;

use super::graph;
use super::model;

/// Pre-indented tree labels: index is the clamped depth, so rows never allocate padding.
const INDENTS: [&str; 9] = [
    "",
    "  ",
    "    ",
    "      ",
    "        ",
    "          ",
    "            ",
    "              ",
    "                ",
];

#[derive(Default)]
pub(crate) struct Histories {
    pub(crate) cpu: graph::History,
    pub(crate) memory: graph::History,
    pub(crate) download: graph::History,
    pub(crate) upload: graph::History,
}

/// Row background as the document last showed it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RowBackground {
    Clear,
    Hovered(u32),
    Selected(u32),
}

/// The non-text paint inputs of a row: heat alphas and the row background. With the text cells
/// unchanged (see `RowText::update`), an equal key means the row's document calls would repeat.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct PaintedRow {
    pub(crate) cpu_heat: u8,
    pub(crate) mem_heat: u8,
    pub(crate) background: RowBackground,
}

/// Formatted cells of one visible row, kept until the value each cell renders changes. A repaint
/// for a click, a key or a scroll (or a sample where the row is unchanged) then reuses these
/// strings instead of formatting a dozen values per row. The raw `Arc<str>` fields make the
/// change test a refcount-free `str` compare while the cell text stays owned here.
#[derive(Default)]
pub(crate) struct RowText {
    /// Process identity: a different PID/start-time pair rebuilds every cell.
    pid: u32,
    start: u64,
    live: bool,
    name: Option<Arc<str>>,
    command: Option<Arc<str>>,
    user: Option<Arc<str>>,
    state: Option<char>,
    depth: Option<u32>,
    threads: Option<u32>,
    priority: Option<i64>,
    nice: Option<i32>,
    rss_kib: Option<u64>,
    virt_kib: Option<u64>,
    cpu: Option<f64>,
    /// What the row's non-text cells last emitted; `None` before the first emit.
    pub(crate) painted: Option<PaintedRow>,
    pub(crate) name_text: String,
    pub(crate) pid_text: String,
    pub(crate) virt_text: String,
    pub(crate) cpu_text: String,
    pub(crate) mem_text: String,
    pub(crate) threads_text: String,
    pub(crate) priority_text: String,
    pub(crate) nice_text: String,
}

impl RowText {
    /// Refreshes the cells whose process value moved. Untouched cells keep their old string.
    /// Returns whether any cell or identity field moved, which is what the row's paint inputs
    /// (name, user, state, command, numbers) are derived from.
    pub(crate) fn update(&mut self, process: &model::Process) -> bool {
        let reset = !self.live || self.pid != process.pid || self.start != process.start;
        let mut changed = reset;
        self.live = true;
        self.pid = process.pid;
        self.start = process.start;
        if reset {
            self.pid_text.clear();
            let _ = write!(self.pid_text, "{}", process.pid);
        }
        if reset
            || self.name.as_deref() != Some(&*process.name)
            || self.command.as_deref() != Some(&*process.command)
            || self.depth != Some(process.depth)
        {
            // `display_name` reads both `name` and `command`, so either one moving rebuilds it —
            // unless the rendered label (indent + display name) is unchanged, e.g. only a later
            // command argument moved. `update` runs on every paint, not only on sample arrival.
            let indent = INDENTS[process.depth.min(8) as usize];
            let label = display_name(process);
            let rendered = !reset && self.name_text.strip_prefix(indent) == Some(label);
            if !rendered {
                changed = true;
                self.name_text.clear();
                self.name_text.push_str(indent);
                self.name_text.push_str(label);
            }
            self.name = Some(Arc::clone(&process.name));
            self.command = Some(Arc::clone(&process.command));
            self.depth = Some(process.depth);
        }
        if reset || self.user.as_deref() != Some(&*process.user) {
            changed = true;
            self.user = Some(Arc::clone(&process.user));
        }
        if reset || self.state != Some(process.state) {
            changed = true;
            self.state = Some(process.state);
        }
        if reset || self.threads != Some(process.threads) {
            changed = true;
            self.threads = Some(process.threads);
            self.threads_text.clear();
            let _ = write!(self.threads_text, "{}", process.threads);
        }
        if reset || self.priority != Some(process.priority) {
            changed = true;
            self.priority = Some(process.priority);
            self.priority_text.clear();
            let _ = write!(self.priority_text, "{}", process.priority);
        }
        if reset || self.nice != Some(process.nice) {
            changed = true;
            self.nice = Some(process.nice);
            self.nice_text.clear();
            let _ = write!(self.nice_text, "{}", process.nice);
        }
        if reset || self.virt_kib != Some(process.virt_kib) {
            self.virt_kib = Some(process.virt_kib);
            // A raw move inside the same rounded bucket leaves the text (and the row) untouched.
            let text_moved = memory_text_into(&mut self.virt_text, process.virt_kib);
            changed |= reset || text_moved;
        }
        if reset || self.cpu != Some(process.cpu) {
            self.cpu = Some(process.cpu);
            let rendered = !reset
                && scratch(format_args!("{:.1}%", process.cpu))
                    .is_some_and(|text| text.as_str() == self.cpu_text);
            if !rendered {
                changed = true;
                self.cpu_text.clear();
                let _ = write!(self.cpu_text, "{:.1}%", process.cpu);
            }
        }
        if reset || self.rss_kib != Some(process.rss_kib) {
            self.rss_kib = Some(process.rss_kib);
            let text_moved = memory_text_into(&mut self.mem_text, process.rss_kib);
            changed |= reset || text_moved;
        }
        changed
    }
}

/// The kernel cuts `comm` to 15 bytes; the executable name from the command line is the full one.
pub(crate) fn display_name(process: &model::Process) -> &str {
    const COMM_LIMIT: usize = 15;
    if process.name.len() < COMM_LIMIT {
        return process.name.as_ref();
    }
    process
        .command
        .split_whitespace()
        .next()
        .and_then(|program| program.rsplit('/').next())
        .filter(|program| program.starts_with(process.name.as_ref()))
        .unwrap_or(process.name.as_ref())
}
/// Fixed stack buffer for comparing a freshly formatted cell against its cached text without
/// touching the owned `String`. `None` on overflow: callers then fall back to refilling.
struct Scratch {
    buf: [u8; 48],
    len: usize,
}

impl Scratch {
    fn as_str(&self) -> &str {
        // Only bytes copied from `fmt` output are stored, which is valid UTF-8.
        std::str::from_utf8(&self.buf[..self.len]).unwrap_or_default()
    }
}

impl std::fmt::Write for Scratch {
    fn write_str(&mut self, text: &str) -> std::fmt::Result {
        let bytes = text.as_bytes();
        let end = self
            .len
            .checked_add(bytes.len())
            .filter(|end| *end <= self.buf.len())
            .ok_or(std::fmt::Error)?;
        self.buf[self.len..end].copy_from_slice(bytes);
        self.len = end;
        Ok(())
    }
}

fn scratch(args: std::fmt::Arguments<'_>) -> Option<Scratch> {
    let mut text = Scratch {
        buf: [0; 48],
        len: 0,
    };
    std::fmt::Write::write_fmt(&mut text, args)
        .ok()
        .map(|()| text)
}

/// Formats a memory size into the reused buffer, returning whether the text moved; `text_ref`
/// then skips unchanged cells. An equal rendering keeps the buffer (no clear/refill). The divisors
/// are binary (1024 and 1024²), so the unit labels are `MiB` and `GiB`, not `MB` and `GB`.
pub(crate) fn memory_text_into(out: &mut String, kib: u64) -> bool {
    let gib = kib as f64 / 1_048_576.0;
    let mib = kib as f64 / 1024.0;
    let args = if kib >= 1024 * 1024 {
        format_args!("{gib:.2} GiB")
    } else {
        format_args!("{mib:.1} MiB")
    };
    match scratch(args) {
        Some(text) if text.as_str() == out => false,
        Some(text) => {
            out.clear();
            out.push_str(text.as_str());
            true
        }
        None => {
            out.clear();
            let _ = out.write_fmt(args);
            true
        }
    }
}

#[cfg(test)]
mod memory_text_tests {
    use super::memory_text_into;

    #[test]
    fn memory_labels_match_binary_divisors() {
        let mut text = String::new();
        assert!(memory_text_into(&mut text, 1536));
        assert_eq!(text, "1.5 MiB");
        assert!(memory_text_into(&mut text, 2 * 1024 * 1024));
        assert_eq!(text, "2.00 GiB");
        assert!(memory_text_into(&mut text, 0));
        assert_eq!(text, "0.0 MiB");
    }

    #[test]
    fn unchanged_rendering_reports_no_move() {
        let mut text = String::new();
        assert!(memory_text_into(&mut text, 4096));
        assert!(!memory_text_into(&mut text, 4096));
        assert_eq!(text, "4.0 MiB");
    }
}
