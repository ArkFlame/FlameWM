V21-OPEN
# L592 terminal selection double triple click

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders; no new Cargo deps; no startup-time connections; no per-call allocation in hot lookup paths; do not add cross-cutting counters/generations across many mutators; do not change which item is shown first or hijack existing navigation keys; no bare printable-key bindings. Write exact file:line evidence of the gap into the unit file BEFORE editing. If after bounded reading (max 6 files) no gap exists, record what you read and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-terminal: verify double-click selects a word and triple-click selects a line in the mouse handler; if one is missing implement with the existing word_chars/Span helpers in selection.rs.

## Status

Status: partial — no production change; both selection behaviors are already wired.

Evidence: `crates/flamewm-terminal/src/app/selection.rs:9-24` counts repeated same-cell presses through 1, 2, 3; `:179-189` selects word bounds via `word_chars` and `Span`; `:209-214` selects the clicked line via `Span`. `crates/flamewm-terminal/src/app/pointer.rs:286-310` routes counts 2 and 3 to those respective handlers and establishes drag anchors. No gap was found in the assigned hot path.

Files changed:
- `docs/fusion/v21-units/L592-terminal-click-select.md` — recorded source evidence and completion limits.

Blockers: none found in source. Runtime behavior remains unverified under the explicit source-only restriction.

Next worst problems found: none assessed; this bounded inspection covered only terminal click selection.

Future acceptance observations (not tests): double-click on a word selects its full word bounds; triple-click selects the full clicked line; subsequent drag extends the corresponding selection; verify punctuation/blank cells and wide-glyph spacer behavior.

Route evidence: loaded `flamewm-source-first`, `flamewm-rust-systems`, `lean-code`, and `no-adhoc-scripts`; read `AGENTS.md`, `docs/fusion/V21-HANDOFF.md` sections 3–12, `docs/ARCHITECTURE.md`, `.opencode/HARNESS.md`, `.opencode/ROUTES.md`, `.agents/README.md`, `.agents/CONTRACTS.md`, and `.agents/JOBS.md`. Version execution was not performed because `scripts/version` invokes forbidden Python.
