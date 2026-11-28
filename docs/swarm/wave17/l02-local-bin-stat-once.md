# l02-local-bin-stat-once
STATUS: PARTIAL

~/.local/bin entries are statx'd about 6 times each at startup (docs/STARTUP_STATX.md). Find the startup path that probes executables (rg is_executable, metadata, exists near PATH walks in flamewm-applications, flamewm-wm session code and flamewm-integrations-linux) and make each directory listed once and each candidate statted once (cache per startup in the owning module). Test with a counting fs seam.

Cite a concrete .vendor/ precedent (path + choice). Each production fix gets a unit test. No visual change. Read docs/STARTUP_STATX.md first.

## Result
crates/flamewm-applications/src/desktop_entry.rs:301, 306-349 — `TryExec` PATH lookups already build a cached directory-name snapshot; repeated queries reuse it and each PATH directory is enumerated once per snapshot. Existing test checks name equivalence and symlink handling, but does not use a counting filesystem seam. No code changed; risk: other PATH executable probes remain uncached, and the stated counting guarantee is not verified. UNBUILT.
docs/STARTUP_STATX.md:7-11 — records the repeated `~/.local/bin` statx calls. No production edit made because the existing `TryExec` snapshot does not cover the terminal, opener, and explorer probes. UNBUILT.
.vendor/smithay-master/anvil/src/shell/xdg.rs:92 — checked as a reference; this concerns Xwayland's environment, not PATH executable probing, so it supplies no relevant precedent. No KDE/Xfce precedent was found in the available `.vendor/` corpus.

PARTIAL — existing `TryExec` caching is present, but this brief's counting filesystem test and coverage of the other executable probes are absent. A matching `.vendor/` precedent was not available; no production changes or visual changes were made. Verification was static inspection only; builds and tests were prohibited by the brief.
