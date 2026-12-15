V21-OPEN
# L467 file chooser and finder

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages, fast paths, caches, scratch buffers, throttles, identity checks or change existing feature semantics; never change constants/strings asserted by existing tests (rg tests first); when adding a variant/field rg EVERY exhaustive match/literal/import and update it, and every new field must have a real consumer. Edit only templates the code actually loads (rg the include_str!/loader first, never ui/index.html). Walk the feature list in order: for each item rg whether it already exists end to end; implement the FIRST missing one and stop. If all exist, name the evidence file:line for each. Docs-only is a failure when something is missing. Append Status, changed paths, next to this file; V21-DONE only if code landed or all items are evidenced present.

## Mission
crates/flamewm-finder features in order: (1) results grouped by Apps, Files, Settings with headers; (2) Up/Down moves selection across groups skipping headers; (3) Enter opens, Ctrl+Enter reveals in Explorer; (4) a result count line; (5) Escape clears query then closes.

Status: V21-OPEN — first ordered grouped-results feature remains absent; no production change retained.
Source evidence:
- `crates/flamewm-finder/src/state.rs:251-290`: one flat result count/index maps quick calculator, apps, actions and file hits; there is no settings result source or group-aware item identity.
- `crates/flamewm-finder/src/paint.rs:245-274`: count line exists (already implemented); section paint emits one mode label, not result group headers.
- `crates/flamewm-finder/src/input.rs:68-75`: Up/Down select adjacent flat-list positions.
- `crates/flamewm-finder/src/keys.rs:56-63`: Enter opens; Shift+Enter reveals. The temporary Ctrl+Enter change was reverted because it is feature (3), not feature (1).
- `ui/finder/finder.html:8-18`: loaded finder template has one section label and fixed row slots, with no group headers.
- `crates/flamewm-finder/src/paint.rs:906`: confirms this is the template loaded by production paint code.
- `crates/flamewm-finder/src/input.rs:51-54`: Escape closes immediately; it does not clear a nonempty query first.
- `crates/flamewm-settings/src/search_field.rs:283-364`: settings owns page/control search matching and indexed search terms, but `SearchNeedle` and its data are crate-private.
- `crates/flamewm-settings/src/app_impl_2.rs:338-347,978-1052`: that search is consumed only by the Settings sidebar and its existing document projection.
- `crates/flamewm-finder/Cargo.toml:11-21`: finder has no settings-crate dependency; copying private settings terms into finder would create a second owner, while adding a settings dependency requires checking the reverse dependency graph and defining a public shared contract.

Changed paths: `docs/fusion/v21-units/L467-finder-groups.md` (status/evidence only). Reverted the prior out-of-order Ctrl+Enter change; `keys.rs` is restored.
Remaining: the first item requires exposing the canonical settings search index through a shared owner/contract, then wiring its real matches with existing app and file results into grouped item indexing and headers. Existing app/file matches are real, but the loaded finder template has only one section label and fixed row slots. No safe partial group change can deliver all three truthful groups without first defining that settings source and its navigation action contract. Do not mark V21-DONE.
Checks: none run or authored, per source-only restrictions.
Next: establish the settings-search source and group model, then implement group headers and group-aware selection as one fully wired feature before proceeding to later list items.
