V21-OPEN
# L685 settings reset to default key

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, or change tested constants/counts/orders; no new Cargo deps; no startup-time connections; no per-call allocation or per-item scans in hot paths; no cross-cutting counters; do not hijack navigation keys; no bare printable-key bindings; no Alt+digit; no whitespace-only edits; no rewording existing text; do not reorder selection/state logic. Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-settings: check whether each control can be reset; if a reset-to-default function exists for a setting and no key is bound, bind Ctrl+R only inside a focused slider row (not global). Else record.

## Evidence

- `src/app_impl_1.rs:734-922` (`SettingsApplication::handle_key_event`) routes focused slider keyboard input; glass sliders are identified with `glass_slider`, and key handling is scoped to the focused slider with no modifiers.
- `src/sliders.rs:17-137` (`GLASS_SLIDERS`) enumerates 17 settings sliders; the module also provides stepping/value mapping, but no per-setting default or reset operation.
- `src/app_impl_1.rs:1690-1692` (`SettingsAction::ResetGlass`) calls `self.client.reset_section("glass")`; this resets the entire glass section, not the focused setting.
- `src/actions.rs:527` and `src/view.rs:402` bind the existing `settings.glass.reset` action to the section-reset control. The control already has a key-independent action; no slider-specific reset operation exists to bind to Ctrl+R.
- Route evidence: loaded `flamewm-source-first`, `flamewm-rust-systems`, `lean-code`, and `no-adhoc-scripts`. Read workspace governance, V21 handoff sections 3-12, architecture, unit, and routed files. Source-only restrictions observed; no `.vendor` precedent applies to this availability check.

## Completion

- Status: partial (no applicable per-setting reset function was found; no production code change).
- Files changed: `docs/fusion/v21-units/L685-settings-reset.md` — records the source-confirmed reset scope and why Ctrl+R is not bound.
- Blockers: the only existing reset operation is section-wide (`glass`), so invoking it from a focused individual slider would reset unrelated settings and would not satisfy the requested per-setting behavior.
- Next worst problem found: none in this bounded reset-key scan.
- Future acceptance observations (not tests): when a per-setting reset operation exists, Ctrl+R should act only for a focused slider, preserve other section values, and remain inert for unfocused controls and text-entry/capture modes.
