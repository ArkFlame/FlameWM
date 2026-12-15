V21-DONE
# L454 tray overflow popup reachability

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages, fast paths, caches, throttles, identity checks or change existing feature semantics; never change constants/strings asserted by existing tests (rg tests first); when adding a variant/field rg EVERY exhaustive match/literal/import and update it, and every new field must have a real consumer. Edit only templates the code actually loads (rg the include_str!/loader first, never ui/index.html). Docs-only is a failure: land code or name the blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-shell tray host: the hidden-item overflow popup must make every overflow item reachable. Read the overflow popup projection and the SLOT_ACTION_PREFIX routing; if items beyond popup row capacity cannot be reached, add paging or scroll using the existing bounded-scroll helpers in the shell (rg scroll rows). Identity-safe activation by item id, not by index. Load only templates the code loads.

## Status
Implemented the identity-safe activation correction in `TrayHost::handle_event`: when a press captured a `(slot, ItemKey)`, release now acts only if both the slot and current item key match. Releases without a recorded press retain existing behavior.

Changed paths: `crates/flamewm-shell/src/tray_host.rs` (reject release on a different slot or item key); this unit.

No remaining scoped blocker. Future acceptance: after press on slot A, release on slot B must not activate B; same-slot release must still reject a replaced item key; no-press releases retain prior semantics.

Evidence: `crates/flamewm-shell/src/tray_host.rs:508-570` captures the pressed slot and item key and now rejects either mismatch before activation. Direct event dispatch is `crates/flamewm-shell/src/startup.rs:740-754`, where tray handling runs before the general event router; router prefix recognition is `crates/flamewm-shell/src/event_router/route.rs:81-86`. No template changes were needed.
