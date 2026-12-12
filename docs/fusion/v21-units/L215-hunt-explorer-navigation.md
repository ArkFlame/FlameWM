V21-DONE
# L215-hunt-explorer-navigation

## Ownership
May edit crates/flamewm-explorer/src/app/navigation.rs and address_bar.rs. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first. Do not weaken documented structural comparisons.

## Mission
Defect hunt in explorer navigation.rs and address_bar.rs (history, path normalisation, back/forward). Read the whole file first. Find THREE concrete defects (wrong edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, and cite file:line plus the failing input. Do not report that things already work; keep reading until you have three.

## Evidence

- Route: all FlameWM source-first; Rust systems; reference mining. Loaded `lean-code`,
  `no-adhoc-scripts`, `flamewm-source-first`, `flamewm-rust-systems`, and
  `flamewm-reference-mining`. Read the required V21 handoff sections 3–12, architecture,
  harness, routes, agent README/contracts/jobs, and this unit. Workspace version was not
  executed because `scripts/version` invokes prohibited Python.
- Current source reviewed: `navigation.rs` (complete), `address_bar.rs` (complete),
  `lib.rs` `Tab` history and address parsing, search worker `start`, navigation completion
  handling, and current navigation fixture. Three defects fixed:
  1. `navigation.rs:30-33`: entering a search query while on an SSH/SFTP remote path left the
     previous local search results and live state active. Input: search locally, navigate to a
     remote folder, submit a non-empty query. Clear the stale search before reporting unsupported.
  2. `navigation.rs:55-62`: search job submission failure preserved prior rows / active flag
     after `Search::start` had already cancelled the prior job. Input: submit a new query after
     the worker channel closes (or when no worker exists). Clear stale search state in both
     failure branches.
  3. `navigation.rs:406-415`: `open_containing` selected the file in the currently displayed
     tab immediately after queuing parent navigation, but completion replaces that tab with the
     pre-selection candidate. Input: open the containing folder of a file outside the current
     directory; the file selection was lost. Apply selection to the pending candidate instead.
- Reference-first lookup: `.vendor` was searched; no usable COSMIC Files tab source was found.
  The architectural note names a historical source path, but its revision and license could
  not be verified from the available checkout, so no precedent is claimed or borrowed.
- Files changed:
  - `crates/flamewm-explorer/src/app/navigation.rs` — clear stale search state on unsupported
    remote search and worker-start failures; preserve file selection through parent navigation.
  - `docs/fusion/v21-units/L215-hunt-explorer-navigation.md` — record source evidence, defects,
    route, limitations, and future acceptance.
- Blockers: no static compiler or runtime verification allowed; no reference revision/license
  established; `fd` unavailable.
- Next worst problems found: no additional source-confirmed navigation defect established in
  the reviewed call paths.
- Future acceptance observations (not tests): remote query rejection shows no prior local hits;
  search worker shutdown clears pending/results state; open-containing lands in the parent with
  the requested file selected, including when completion is asynchronous.
- Verification: source-only review of the edited branches and their callers. Nothing compiled,
  tested, formatted, or run; git was not used.
