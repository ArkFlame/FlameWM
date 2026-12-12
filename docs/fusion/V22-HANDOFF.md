# FlameWM V0.0.22 — V21 execution recovery and continuous Desktop FUSION

SOURCE ONLY / UNBUILT / UNTESTED. Continuation overlay, not a reset. Product spec + 60 briefs (U/N/B/A/H/T/S/E/P/G) remain in `V21-HANDOFF.md` (appendix, authoritative for product); V22 prevails for orchestration/phase. Ledger: `V21-QUEUE.md`, `V21-CHECKPOINT.md`, `v21-units/` (original IDs kept; V22 recovery adds R-IDs/L3x units). V20 release exception expired. Base v0.2.48 / bac1497a3.

## Rules
- No builds/compile/cargo check/test/clippy/run/bench, no test authoring/execution, no profiling/smoke/launch/mock preview/screenshot/install/package/release/version bump/USB. Applies to parent, workers, MCP, scripts, hooks, CI. Noncompiling `cargo fmt` allowed. Preserve existing tests.
- Parent owns git: commit exact named paths as UNBUILT/UNTESTED; push only via authorized source-only route; pre-push hook runs python3 architecture guard (not authorized) -> commit locally, record once, continue. No bypass/force.
- 10 ACTUALLY ACTIVE workers (Luna -> SubQ free -> native Claude). Monitors are not workers. Refill BEFORE review/status/commit/wait. 20+ ready briefs. Two no-code retries of the same scope -> split scope or change provider.
- UI: read root `FLAMEWM_V0.0.21_UI_REFERENCE.html` (mirror `V21-UI-REFERENCE.html`) before UI edits; native components; no browser runtime.

## Worker contract (in `v21-units/_BRIEF.md`)
Production source editor, not a doc scout. Edit files under ownership, wire callers, list exact changed paths, symbols, before/after mechanism, remaining gaps. Never claim runtime/benchmark results. No git by workers.

## Completion states
QUEUED -> ACTIVE (provider run id) -> RETURNED (terminal, unreviewed) -> EDITED (diff recovered) -> REVIEWED -> LANDED (parent commit) | BLOCKED (concrete reason) | NO-OP (evidence). A return is not completion.

## Recovery findings (2026-12-12 22:05)
- Round-1 L01-L10 returned in ~2 min each. Cause (from unit files, not guessed): workers stopped at "needs shared-file/API change" (wrote .hub.md), or concluded no confirmed defect in owned scope; they read-and-wrote docs only. Not a permission/cwd failure (cwd = repo root, edits to ui/*.css and crates/*.rs succeeded elsewhere).
- Fix applied: `_BRIEF.md` ROUND-2 RULES (shared edits allowed; "needs API discovery" is not a stop; skip harness docs; edit within ~15 tool calls). Requeues: L27->L34, L21->L35, L25->L36.
- Real source landed so far: start hover same-slot short-circuit (start_view.rs); Start single-owner hover (css hover fill removed); launcher/tray entry slices; finder/search.rs, settings nav.rs, task-manager app.rs, projection/audio.rs nits; V20 gaps: Journal::open_existing + recovery line fix.

## Recovery units (R-IDs map onto existing lanes; do not duplicate writers)
R01 L04/L11 hover path; R02 L05/L24 renderer damage; R03 L02/L21/L35 NM; R04 L03/L22 BlueZ; R05 L09/L28 Explorer marquee; R06 start ghost (done css; ongoing app list); R07 L01/L23 shared components; R08 L12 tray routing; R09 L06/L25/L36 mixer; R10 L07/L29 task manager; R11 L08/L29 settings; R12 L10/L26 terminal; R13 taskbar hover cross-review; R14 start app list dedup; R15 NM credential lifecycle; R16 BT lifecycle; R17 radio/airplane; R18 audio perf; R19 task-manager sampler; R20 explorer/finder incremental; R21 widget/tray revisions; R22 gaming compositor; R23 V20 idle costs; R24 viewport/focus contract; R25 renderer shared cache; R26 IPC audit; R27 integrated review; R28 fresh scouting.
