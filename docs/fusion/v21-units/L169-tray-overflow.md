V21-OPEN
# L169-tray-overflow

## Ownership
May edit crates/flamewm-shell/src/tray_host.rs, taskbar tray code. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Tray: overflow popup lists hidden icons, updates only changed icon cells, menu requests debounced.

## Evidence

## Status: partial

- Files changed: none. `crates/flamewm-shell/src/tray_host.rs:64-85` already pages
  overflow items; `:561-747` projects changed slots and the chevron only.
- `crates/flamewm-shell/src/tray_host.rs:141-159`, `:426-466`, and `:528-550`
  already bound menu requests with a deadline and fallback. `crates/flamewm-shell/src/app/tray.rs:9-32`
  opens pending menus and coalesces tray updates into dirty-driven projection.
- Blockers: source review found no safe, source-confirmed next change within this unit's
  ownership. Nothing was modified. `V21-OPEN` remains because no useful code landed.
- Next worst problems found: none evidenced by the bounded source review; do not infer
  a defect from the mission statement alone.
- Future acceptance observations (not tests): overflow entries remain reachable across
  pages; unchanged tray cells do not reproject; repeated menu requests stay bounded,
  and timeout/fallback leaves no stuck pending menu.
