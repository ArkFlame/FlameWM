V21-OPEN
# L746 settings control tab order doc audit

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol exists. No builds/tests/git. Smallest coherent change only (under ~40 changed lines). Do NOT remove or rebind any existing key (F6, Tab, etc.), change struct constructors of shared structs, rewrite tested comparators/ordering, delete/reorder routing/caches, change constants/fields/key semantics; no new Cargo deps; no startup-time connections; no per-item scans in hot paths; no cross-cutting counters; no focus-key hijack; terminal modified F-keys must still reach the child; no key-release handlers; no bare printable-key bindings; no whitespace-only edits; no rewording; never touch flamewm-render-x11 or damage logic. Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-settings: record any control reachable by mouse but not keyboard on one page (Displays) with file:line; implement one fix if a focus id/attribute is simply missing.

## Evidence
- `crates/flamewm-settings/src/view.rs:15-17`, `document() -> Result<UiDocument, String>`: decodes the compiled UI and enables keyboard focus.
- `crates/flamewm-ui-document/src/focus.rs:6,13`: focusable nodes are elements with non-empty `data-action`.
- `ui/settings.html:86-88`: output paging and numbered output selectors are actionable buttons.
- `ui/settings.html:91`: display arrangement nodes are actionable buttons; `app_impl_3.rs:91-101` supplies their runtime label and selected state.
- `ui/settings.html:91` also declares `display-canvas` as `role="application"`; `display-canvas-status` at the same line describes it.
- `crates/flamewm-settings/src/app_impl_3.rs:66-125`, `sync_display_canvas(&self, document: &mut impl UiDocumentAccess) -> Result<(), String>`: updates canvas visibility, node labels/pressed state, and status; node IDs match the HTML actions.
- `crates/flamewm-settings/src/app_impl_3.rs:127-165`, `sync_display_scale(&self, document: &mut impl UiDocumentAccess, preview: Option<u16>) -> Result<(), String>`: updates slider value state and geometry; it does not alter the actionable track's focus identity.
- `crates/flamewm-ui-document/src/focus.rs:13-15`, `is_focusable(node: &CompiledNode) -> bool`: confirms non-empty action eligibility; `crates/flamewm-ui-document/src/focus.rs:20-25`, `next_focusable(...)`: traverses eligible nodes.

Audit result: no missing focus id/attribute identified. The canvas nodes and scale track have actions and are in keyboard-focus traversal; no production change is justified.

## Status
V21-OPEN — partial (source audit only; no defect confirmed and no production code landed).

Changed paths: this unit file only — recorded source evidence and the no-gap conclusion.

Blockers: none, other than builds/tests/apps being explicitly prohibited.

Next worst source-confirmed problem: `ui/settings.html:91` marks the whole arrangement canvas `role="application"`, while its child nodes are individually actionable buttons. The static audit does not establish whether the role affects actual keyboard traversal or interaction; runtime observation is needed before changing it.

Future acceptance observations (not tests): in the running Displays page, Tab/Shift+Tab reaches visible paging, output selection, canvas-node, and scale controls in sensible order; Enter/Space activates focused buttons; the canvas nodes expose connector labels and selected state; the scale track announces current value and disabled state when no output is selected; focus remains visible after page synchronization.
