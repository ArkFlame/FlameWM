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
    depth: Option<u32>,
    threads: Option<u32>,
    priority: Option<i64>,
    nice: Option<i32>,
    rss_kib: Option<u64>,
    virt_kib: Option<u64>,
    cpu: Option<f64>,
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
    pub(crate) fn update(&mut self, process: &model::Process) {
        let reset = !self.live || self.pid != process.pid || self.start != process.start;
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
            // `display_name` reads both `name` and `command`, so either one moving rebuilds it.
            self.name = Some(Arc::clone(&process.name));
            self.command = Some(Arc::clone(&process.command));
            self.depth = Some(process.depth);
            self.name_text.clear();
            self.name_text
                .push_str(INDENTS[process.depth.min(8) as usize]);
            self.name_text.push_str(display_name(process));
        }
        if reset || self.threads != Some(process.threads) {
            self.threads = Some(process.threads);
            self.threads_text.clear();
            let _ = write!(self.threads_text, "{}", process.threads);
        }
        if reset || self.priority != Some(process.priority) {
            self.priority = Some(process.priority);
            self.priority_text.clear();
            let _ = write!(self.priority_text, "{}", process.priority);
        }
        if reset || self.nice != Some(process.nice) {
            self.nice = Some(process.nice);
            self.nice_text.clear();
            let _ = write!(self.nice_text, "{}", process.nice);
        }
        if reset || self.virt_kib != Some(process.virt_kib) {
            self.virt_kib = Some(process.virt_kib);
            memory_text_into(&mut self.virt_text, process.virt_kib);
        }
        if reset || self.cpu != Some(process.cpu) {
            self.cpu = Some(process.cpu);
            self.cpu_text.clear();
            let _ = write!(self.cpu_text, "{:.1}%", process.cpu);
        }
        if reset || self.rss_kib != Some(process.rss_kib) {
            self.rss_kib = Some(process.rss_kib);
            memory_text_into(&mut self.mem_text, process.rss_kib);
        }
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
/// Formats a memory size into the reused buffer; `text_ref` then skips unchanged cells.
pub(crate) fn memory_text_into(out: &mut String, kib: u64) {
    out.clear();
    if kib >= 1024 * 1024 {
        let _ = write!(out, "{:.2} GB", kib as f64 / 1_048_576.0);
    } else {
        let _ = write!(out, "{:.1} MB", kib as f64 / 1024.0);
    }
}
