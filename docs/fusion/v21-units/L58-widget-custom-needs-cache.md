V21-DONE
# L58-widget-custom-needs-cache

## Ownership
crates/flamewm-desktop/src/widgets/** (you own it; L54 landed the uptime fix, re-read).

## Mission
Source-confirmed by L54: `custom_needs` reparses custom widget templates on the scheduler and sync paths. Cache the parsed needs (sample kinds required) keyed by the widget revision/template identity so unchanged widgets never reparse, invalidate on template/revision change and widget removal, bound the cache, and update every caller. Then scan the same crate for the next per-tick allocation/reparse and fix it.

## Handoff sections
9, 11 (G01)

## Evidence

- Workspace version: `0.2.48` from `Cargo.toml`; `scripts/version` was read but not run because it invokes Python, which is prohibited.
- Route: `flamewm-source-first` (required), `flamewm-semantic-modularization` (cache stays in desktop widget owner), `flamewm-rust-systems` (Rust state/lifecycle), `flamewm-performance-proof` (source-only; no performance claim). Also loaded `no-adhoc-scripts`.
- Current callers traced: `sampling.rs::{WidgetState::arm, WidgetState::sample}`, `render.rs::{sync_widgets, sync_wall_time_slots, sample_slots_with_needs}`. Template edits commit through `actions.rs::commit_edit`; removal is handled by `actions.rs`.
- Reference-first: searched `.vendor/**` for custom widget placeholder/markup parsing mechanisms; no applicable precedent was found. No reference source was copied.
- Implementation: `CustomNeedsEntry` is keyed by widget ID and exact template text; the cache is bounded by `MAX_WIDGETS`, refreshes changed entries, and prunes removed/non-custom widgets. Scheduling, sampling, wall-time redraw selection and sampled-slot projection now consume cached needs.
- Source-only review performed on the changed definitions and callers. No test, formatter, build, runtime, or Git command was run, as prohibited by the brief.

## Delivery

- Status: partial (useful custom-needs cache landed; follow-up source scan found another hot-path reparse).
- Files changed:
  - `crates/flamewm-desktop/src/widgets/mod.rs` — per-widget bounded needs cache state.
  - `crates/flamewm-desktop/src/widgets/sampling.rs` — cache refresh, template/removal invalidation, and scheduling/sampling use.
  - `crates/flamewm-desktop/src/widgets/render.rs` — wall-time and sample-slot callers use cached needs.
  - `docs/fusion/v21-units/L58-widget-custom-needs-cache.md` — evidence and handoff record.
- Blockers: compilation and verification were explicitly forbidden; Rust type/borrow integration remains unverified.
- Next worst source-confirmed issue: `sync.rs::sync_custom` reparses markup via `parse_markup` and `fit_lines` whenever custom content is redrawn. Follow up with a bounded parsed-markup cache keyed by widget identity, template, and base style.
- Future acceptance observations: unchanged template needs are not reparsed across scheduler/sample/sync activity; edited templates update every scheduling and redraw decision; removed widgets leave no cache entries; mixed custom and built-in widgets retain prior cadence and visible sample updates. No runtime or measured performance claim is made.
