V21-DONE
# L08-settings-ux

## Ownership
crates/flamewm-settings/**, ui/settings.html, settings schema in flamewm-platform settings (coordinate schema edits through a .hub.md).

## Mission
Compact grouped navigation, search over real labels navigating to fields, percent sliders only where the field is a bounded percentage with correct units/step, switch/enum/numeric by type, async enumeration probes with stale-response cancellation, no writes on hover, exclusions refresh/restart-required truth (V20 gap: exclusions read only at startup), keep V20 scheduler defaults off.

## Handoff sections
3, 7, 11 (S01-S04)

## Status
Partial source-only slice landed. `crates/flamewm-settings/src/nav.rs` now uses the existing once-folded navigation labels for its local search contract too, removing duplicate per-call lowercasing; current sidebar already routes Enter to the first matching page.

## Evidence
- `crates/flamewm-settings/src/nav.rs`: `NAV_FOLDED` is the canonical normalized title/keyword index; row projection and empty-state checks use it.
- `crates/flamewm-settings/src/app_impl_2.rs`: sidebar search Enter opens first matching page; page rows are keyed and only reprojected when query/selection/accent changes.
- `.vendor/coconut-main/apps/settings/src/views/layout.rs` (local reference; revision/license not established): settings layout owns a search controller and provides it to the view; no transferable label-navigation behavior confirmed.
- Loaded routes: `flamewm-source-first`, `flamewm-semantic-modularization`, `flamewm-reference-mining`, `lean-code`, `no-adhoc-scripts`.

## Files changed
- `crates/flamewm-settings/src/nav.rs` — unify test-side page matching with the production folded-label index; no behavior change intended.

## Blockers and next problems
- Mission remains partial: search is page-level with hand-authored keywords, not actual setting labels/field navigation; no grouped compact navigation, type-specific inputs, async stale-response audit, or exclusion refresh/restart truth addressed.
- Further field-search/navigation likely needs UI action and setting schema/caller coordination; avoid schema edits without the required `.hub.md` request.
- Next highest-value work: trace exclusion refresh and restart signaling end-to-end, then implement only within assigned owner paths if existing contracts support it.
- No tests authored or run, and no build/check/run performed, per source-only restriction. Future acceptance: verify labels route to existing fields; stale probe results are discarded after page changes; exclusions reflect refresh/restart-required status; slider units/range/step match stored values.

## Evidence
