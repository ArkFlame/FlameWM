V21-DONE
# L744 notification center home end

Evidence before edit: `crates/flamewm-shell/src/focus_keys.rs:30-42` handles only Up/Down in `list_focus_after`; callers are `crates/flamewm-shell/src/notification_center.rs:454-455` and `crates/flamewm-shell/src/app/clipboard_session.rs:100-105`. `crates/flamewm-shell/src/event_router/overflow_keys.rs:96-100` already maps Home to first and End to last. `.vendor/**` has no files available, so no upstream revision/license precedent was available.

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol exists. No builds/tests/git. Smallest coherent change only (under ~40 changed lines). Do NOT remove or rebind any existing key (F6, Tab, etc.), change struct constructors of shared structs, rewrite tested comparators/ordering, delete/reorder routing/caches, change constants/fields/key semantics; no new Cargo deps; no startup-time connections; no per-item scans in hot paths; no cross-cutting counters; no focus-key hijack; terminal modified F-keys must still reach the child; no key-release handlers; no bare printable-key bindings; no whitespace-only edits; no rewording; never touch flamewm-render-x11 or damage logic. Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-shell focus_keys.rs list_focus_after: verify Home/End move to first/last item; add if missing within that helper only (it is shared: check all callers first and keep behavior for existing keys).

Status: landed.
Files changed:
- `crates/flamewm-shell/src/focus_keys.rs` — list navigation now maps Home to index zero and End to the final index; existing Up/Down behavior and empty-list guard remain unchanged.
- `docs/fusion/v21-units/L744-focus-keys-home-end.md` — recorded source evidence and completion.
Blockers: none. No reference corpus was present.
Next worst problems found: none confirmed in this scoped helper; existing Home/End handling in `event_router/overflow_keys.rs` is already present.
Future acceptance observations: on nonempty notification and clipboard lists, Home selects the first row and End the last from both unset and existing focus; empty lists produce no focus, while Up/Down retain current clamped behavior.
