V21-OPEN
# L863 terminal scrollback bound

You MAY and MUST edit the real production files named. Before editing: (1) read the whole function and its #[cfg(test)] module and confirm no existing test asserts the old behaviour (rg the fn name in tests; if one does, do NOT edit); (2) rg every helper you call and confirm it exists with that exact signature; (3) a handler for a key must return only for the keys it handles, never swallow others. No builds/tests/git. Max 30 changed lines, 2 files. No signature changes, rewording, ui/*.html edits, never touch flamewm-render-x11, ui/shell/flamewm.css, or quick_controls audio focus. Write file:line evidence BEFORE editing. If no safe gap record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-terminal: verify scrollback line count has a const max and old lines drop; add the bound at the push site if missing.

## Evidence
- Route: `flamewm-source-first`, `flamewm-rust-systems`; source-only review, workspace version 0.2.48 (Cargo.toml), Rust 2024/MSRV 1.89.
- `src/screen.rs:289-319`: `push_history_into` is the shared append path; it evicts the oldest line and increments `scrollback_drops` whenever the configured limit is exceeded. Both producers call it (`src/screen.rs:401-417`, `:505-525`).
- `src/store.rs:140-161`: default history is 10,000 lines and parsed configuration is clamped to 0..=1,000,000. `src/app.rs:423-429` passes that configured bound to `Session::start`; `src/session.rs:81-89` passes it to `Screen::new`.
- Existing fixtures `src/screen/tests/mod.rs:257-284` cover capped pushes, zero/low limits during resize, oldest-line eviction, and retention of newest lines. No missing push-site bound was found. The screen bound is dynamic (configured), not a single global constant; imposing another cap would change accepted configuration absent defect evidence.
- No `.vendor` precedent needed: the current owner already implements bounded-ring behavior.

## Status
- Status: partial (no source defect found; no production code changed).
- Files changed: this unit file — records the source trace and disposition.
- Blockers: none; implementation is already bounded at the common push owner.
- Next worst problems found: configured cap permits up to 1,000,000 lines; investigate memory budget only with source-backed evidence and explicit policy.
- Future acceptance observations: sustained output and resize retain no more than the configured line count; oldest absolute indices advance by the drop count; zero limit retains no history.
- Route evidence: `flamewm-source-first` and `flamewm-rust-systems` loaded. Required route from `.opencode/ROUTES.md` is source-first; no source change, build, test, or runtime claim.
