V21-OPEN
# L10-terminal-idle-gaming

## Ownership
crates/flamewm-terminal/** first; then widgets/idle/gaming (flamewm-desktop widgets, GameMode follow-ups, IPC/reactor) as discovered; V20 gaps (flamewm-integrations-linux resource_* is parent-owned: report, do not edit).

## Mission
PTY fair bounded drain with pending wake, dirty rows/cells and scroll strips, hidden tab paint pause with I/O drain, bounded history. Then desktop widget revision gating, hidden/covered no paint, IPC dedup. Preserve ANSI/Unicode/IME/alternate screen and the earlier terminal false-cache lesson.

## Handoff sections
9, 11 (P01-P03, G01-G06)

## Evidence

### Final pass (source-only)

- Status: V21-OPEN. No production source files changed; no useful fix was safely identified in this pass.
- Source evidence reviewed: `crates/flamewm-terminal/src/session.rs` batches PTY output in 8 KiB events, caps queued output at 4 MiB, and parks the reader under backpressure; `crates/flamewm-terminal/src/wake.rs` bounds dispatch to 256 KiB / 4 ms and rotates output across tabs. `crates/flamewm-terminal/src/screen/history.rs` compacts history lines and bounds its free-buffer lists to 64 per kind.
- Blocker: these inspected paths already implement the apparent bounded-drain and bounded-history mechanisms. The still-unverified terminal paint and hidden-tab lifecycle paths were not traced sufficiently to justify a behavioral edit. No widgets, idle, gaming, IPC, or reactor change was established by the available source evidence.
- Reference evidence: no `.vendor/**` source was inspected or used in this pass; no upstream precedent is claimed.
- Next source-confirmed problems: none established. Next investigation should trace terminal dirty-cell/row propagation into rendering and tab visibility into paint scheduling, then inspect widget hidden/covered paint and gaming compositor work before selecting a fix.
- Future acceptance observations (do not execute in this source-only phase): verify bounded fair PTY progress without lost output/input under sustained flood; dirty-cell/row and scroll-strip paint correctness across alternate-screen, resize, selection, Unicode and cursor updates; hidden tabs continue draining I/O without painting; scrollback remains bounded. For widgets/game paths, compare visible/hidden/covered update behavior and true-fullscreen versus side-by-side composition while preserving visible cadence.
- Checks: none run; nothing compiled or tested, as required.
