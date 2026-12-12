V21-DONE
# L214-hunt-terminal-pointer

## Ownership
May edit crates/flamewm-terminal/src/app/pointer.rs and tabs.rs. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first. Do not weaken documented structural comparisons.

## Mission
Defect hunt in terminal pointer.rs and tabs.rs (selection, wheel, tab hit-test). Read the whole file first. Find THREE concrete defects (wrong edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, and cite file:line plus the failing input. Do not report that things already work; keep reading until you have three.

## Evidence

### Route and source evidence

- Loaded `lean-code`, `flamewm-source-first`, `flamewm-rust-systems`, and `no-adhoc-scripts`.
- Read repository `AGENTS.md`, `docs/fusion/V21-HANDOFF.md` (sections 3–12), `docs/ARCHITECTURE.md`,
  and `.agents/{README,CONTRACTS,JOBS}.md`; route files `.opencode/HARNESS.md` and `.opencode/ROUTES.md`.
- `scripts/version` is Python-backed; it was not run because Python execution is prohibited by this brief.
- `.vendor/**` has no available files. No external precedent was used; `crates/flamewm-terminal/src/screen/charset.rs`
  is the local authoritative display-width implementation (`char_width`).

### Defects fixed

1. `crates/flamewm-terminal/src/app/tabs.rs:17-24,263-276`: bar labels and tab/close hit regions counted Unicode scalar values,
   while the terminal grid uses display cells. A wide title such as `東京` made the close hit target overlap its
   label and shifted following tabs. Bar text run widths and hit regions now use `char_width`.
2. `crates/flamewm-terminal/src/app/tabs.rs:140-153`: `close_tab` left `Rename.tab` unchanged. Closing an earlier tab while
   renaming a later tab caused the rename to target the next tab; closing the renamed tab left a stale rename state.
   The rename is now canceled on its tab's close and its index decremented when an earlier tab closes.
3. `crates/flamewm-terminal/src/app/pointer.rs:110-117,389-400`: scroll actions always reached the focused terminal pane, even when
   the current view was Settings or the pointer was over the tab/banner rows. Those scroll inputs unexpectedly
   changed terminal scrollback or sent mouse/arrow reports. Wheel handling now ignores non-terminal views and
   non-pane header rows.

### Changed files

- `crates/flamewm-terminal/src/app/tabs.rs` — display-cell-aware tab bar text/hit geometry and rename lifecycle.
- `crates/flamewm-terminal/src/app/pointer.rs` — ignore wheel actions outside terminal pane rows/view.

### Blockers and remaining observations

- Static source review only. No tests were authored or run, and no code was compiled or executed, as required.
- Next source-confirmed issue to assess: `pointer` reduces every nonzero wheel `dy` to one direction, so event magnitude
  is discarded; the event's unit/normalization contract must be established before changing scroll cadence.
- Future acceptance observation: wide and combining-character titles should render with correctly aligned tab, close,
  settings, and new-tab hit regions; close tabs before/at/after the active rename target; wheel over terminal panes,
  tab/banner rows, and Settings must affect only the intended surface.
