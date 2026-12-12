V21-OPEN
# L160-settings-theme-apply

## Ownership
May edit crates/flamewm-settings/src/**theme*.rs after re-reading (others edit settings files). Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Settings theme/accent change: apply with one snapshot publish, no per-control repaint storm.

## Evidence

- Route: `flamewm-source-first`, `flamewm-semantic-modularization`,
  `flamewm-rust-systems`; `.vendor` reference-mining was not needed because no
  implementation was authorized or indicated by the owned source.
- Workspace version: `Cargo.toml:5-8` reports `0.2.48`, Rust 2024, MSRV 1.89.
- Current owner inspection: `crates/flamewm-settings/src/theme_picker.rs:304-353`
  owns the icon/cursor theme registry and selected-preview lookup;
  `:404-440` scans and builds that registry off-thread; `:536-544` publishes
  scan completion to the settings reactor. This file contains no accent handling
  or settings-snapshot publication path. Its existing per-row projection cache
  types (`:207-302`) are for picker markup, not applying theme/accent settings.
- The requested one-snapshot apply behavior cannot be implemented in the owned
  `theme*.rs` source without changing a controller/settings owner outside this
  unit's allowed paths. The next relevant source to assign is the controller
  path that handles appearance/accent actions and publishes the authoritative
  settings snapshot. No production source was changed; keep `V21-OPEN`.
- Constraints followed: no Git, Cargo, tests, builds, apps, scripts, or vendor
  changes. `scripts/version` was read, not run, because it invokes prohibited
  Python; version evidence comes from `Cargo.toml`.

## Completion

- Status: partial (blocked by the unit's source ownership boundary).
- Files changed:
  - `docs/fusion/v21-units/L160-settings-theme-apply.md` — recorded source
    evidence and the ownership blocker.
- Blockers: one-snapshot theme/accent application belongs to settings controller
  paths outside this unit's permitted `theme*.rs` ownership.
- Next worst problem found: trace and assign the controller's appearance/accent
  action-to-snapshot path; do not alter shared settings/control owners here.
- Future acceptance observations (not tests): a theme/accent interaction applies
  the authoritative settings snapshot once, and visible controls consume the
  resulting state without per-control repaint publication.
