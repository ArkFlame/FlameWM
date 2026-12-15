V21-DONE
# L575 settings wallpaper or theme apply feedback

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders; no new Cargo deps; no startup-time connections; no per-call allocation in hot lookup paths (hover, nth, paint); do not make error handling stricter or change which item is shown first; no bare printable-key bindings. Write exact file:line evidence of the gap into the unit file BEFORE editing. If after bounded reading (max 6 files) no gap exists, record what you read and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-settings: find a setting action that mutates control state but shows no status feedback on failure (execute returns Err but UI status unchanged); wire the Err string to the existing status/toast field for ONE action; record file:line.

## Evidence before edit
- `crates/flamewm-settings/src/app_impl_1.rs:1560-1569`: `ThemePickerSelect` validates picker/row, then `apply_text(kind.setting_key(), id)?` returns an error directly without updating `theme_status`.
- `crates/flamewm-settings/src/lib.rs:119`: existing `theme_status: Option<String>` field.
- `crates/flamewm-settings/src/app_impl_2.rs:1280-1282`: `theme_status` is projected into `theme-install-status`.

## Status
- Landed: failed theme application now copies the returned error into `theme_status` before returning the same error (`crates/flamewm-settings/src/app_impl_1.rs:1568-1570`).
- Files changed:
  - `crates/flamewm-settings/src/app_impl_1.rs`: retain the apply error in the theme picker status field.
  - `docs/fusion/v21-units/L575-settings-error-feedback.md`: record evidence, outcome, and follow-up.
- Blockers: compilation and tests were forbidden by the task brief; visual/runtime projection was not verified.
- Next worst source-confirmed problem found: wallpaper chooser completion failures are accumulated and returned at `crates/flamewm-settings/src/app_impl_1.rs:963-1009`; inspect whether that error path reaches visible status.
- Future acceptance observations (not tests): on a theme setting write failure, verify the exact returned error appears in the existing theme status node while the picker remains open; on success, verify the picker closes as before.
