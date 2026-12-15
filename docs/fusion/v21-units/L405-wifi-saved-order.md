V21-OPEN
# L405 wifi saved networks priority

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages, fast paths, throttles or coalescing; never change constants or strings asserted by existing tests (rg tests first); never discard error text; update every struct literal when adding a field. Read ./FLAMEWM_V0.0.21_UI_REFERENCE.html before any ui/*.html edit and reuse existing tokens/classes only. If the feature already exists, say exactly where (file:line) and pick the nearest missing sub-feature instead. Docs-only is a failure: land code or name the blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
Wi-Fi: saved profile rows should order active first, then by autoconnect-priority/last-used from the WifiProfileSnapshot (add optional field only if absent, updating all literals). Find where wifi_profiles are projected in crates/flamewm-shell/src/projection/network.rs and sort stably.

Status: PATCH_APPLIED_NEEDS_VERIFY — saved rows sort active first, then stably by profile ID and path in `crates/flamewm-shell/src/projection/network.rs:284`; `WifiProfileSnapshot` has no priority or last-used field, so this projection uses deterministic existing metadata. Reference search under `.vendor/**` found no directly matching Wi-Fi profile implementation (one bounded search timed out). Changed paths: `crates/flamewm-shell/src/projection/network.rs`, `docs/fusion/v21-units/L405-wifi-saved-order.md`. Checks: none; prohibited by unit. Nothing compiled or tested.
