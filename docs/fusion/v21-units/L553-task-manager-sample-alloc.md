V21-OPEN
# L553 task-manager sample allocation

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders; no new Cargo deps; no startup-time connections; do not make error handling stricter; no bare printable-key bindings. Never trade visible cadence for CPU. Every change must be provably behavior-preserving or a clear user-visible fix, with the exact file:line evidence of the defect written in the unit file BEFORE editing. If you cannot find a real defect after bounded reading (max 6 files), record exactly what you read and leave the unit V21-OPEN. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-task-manager/src/model.rs: per-second sampling: find a Vec/String allocated per process per sample that can reuse an existing scratch (the file already has reused buffers like self.text); implement only where the reuse is local and safe. L452 was reverted once for cloning cores; do not repeat that.

## Evidence

Loaded route skills: `flamewm-source-first`, `flamewm-rust-systems`, `lean-code`.
Workspace version read from `Cargo.toml`: 0.2.48; Rust edition 2024, MSRV 1.89.
Read required handoff sections 3–12. `scripts/version` was inspected but not run because it invokes Python, which this task forbids.

Current-source review (one file, within the six-file cap): `crates/flamewm-task-manager/src/model.rs`.
Read `read_text` (201–211), `load_cpu_into` (216–221), `parse_stat_bytes` (279–360),
`read_proc`/`read_proc_prefix`/`proc_path` (382–405), `command_into` (431–440),
`load_summary`/`uptime_text` (504–534), `Sampler::collect` (536–631),
`Sampler::sample_task` (633–773), and `assign_depths` (779 onward).
The per-sample process walk reserves `result.processes` (596) and pushes each sampled process
(613); scratch path/read/text buffers, the core counters, parents map, and CPU ranking have
reused owners. `parse_stat_bytes` explicitly avoids a per-read field `Vec` (293–295);
`sample_task` clones `Process` only into the replay cache (771), whose text fields are `Arc<str>`
(21–33), not per-sample `String` copies. `command_into` uses the reusable text buffer (431–440)
and fallback command formatting also writes into it (744–755). `load_summary` does allocate a
`String` each sample (504–514), but it is a single system-wide load string, not a per-process
allocation and has no safe local scratch owner in the current API. The core-per-sample collection
(557–566) is likewise system-wide and was explicitly excluded from this per-process mission.

No source-confirmed per-process `Vec`/`String` allocation with safe local scratch reuse was found;
no production edit made. Vendor search found no relevant process-sampling precedent, so none was
used.

## Status

Status: partial — source review complete; no useful production code landed, so V21-OPEN remains.
Files changed:
- `docs/fusion/v21-units/L553-task-manager-sample-alloc.md` — records bounded source findings and future acceptance observations.
Blockers: no matching per-process allocation defect identified in the reviewed sampling path.
Next worst problems found: `load_summary` allocates one system-wide `String` each sample (model.rs:504–514); out of this unit's per-process scope.
Future acceptance observations (not tests): sample a stable process population and observe that unchanged per-process names/commands remain shared while sampled rows and visible cadence stay unchanged.
Verification: no build, check, test, runtime, profiling, or git command run, as required.
