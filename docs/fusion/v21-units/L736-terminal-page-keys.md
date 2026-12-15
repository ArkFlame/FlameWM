V21-OPEN
# L736 terminal scrollback page keys

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller (avoid signature/return-type changes; verify every referenced symbol exists). No builds/tests/git. Smallest coherent change only. Do NOT rewrite tested comparators/ordering, delete/reorder routing/caches, change tested constants/fields/key semantics; no new Cargo deps; no startup-time connections; no per-item scans in hot paths; no cross-cutting counters; no focus-key hijack; do not change modified F-key passthrough in the terminal; no key-release handlers (use the same phase as sibling handlers); no bare printable-key bindings; no whitespace-only edits; no rewording; never touch flamewm-render-x11 or damage logic. Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-terminal: verify Shift+PageUp/PageDown scroll a page of scrollback and are not forwarded to the child; add if missing.

## Evidence

- `crates/flamewm-terminal/src/app/keyboard.rs:17-20`: handles press events only, consistently with sibling keys.
- `crates/flamewm-terminal/src/app/keyboard.rs:115-139`: Shift+PageUp/PageDown aliases are consumed when Ctrl/Alt are absent and the alternate screen is inactive; offset changes by `screen.rows()`, clamps to scrollback bounds, cancels an active glide, then returns before child encoding.
- `crates/flamewm-terminal/src/app/keyboard.rs:140-154`: remaining keys are encoded and sent to the focused child, confirming the page-key branch prevents forwarding.
- `crates/flamewm-terminal/src/keys.rs:105-121, 138-160`: page key aliases normalize to `prior`/`next`, and unconsumed page keys have normal child encodings.
- `crates/flamewm-terminal/src/app/keyboard.rs:299-328`: while find is open, non-find keys are intentionally dropped; this is a separate modal behavior, not a page-key forwarding defect.
- `.vendor/**`: no local reference corpus was found; no upstream precedent used.

## Status

- Status: partial (requested behavior already exists; no production change was warranted).
- Files changed:
  - `docs/fusion/v21-units/L736-terminal-page-keys.md`: records source evidence, disposition, and future acceptance observations.
- Blockers: source-only restrictions prohibit execution-based verification; no code gap found.
- Next worst problems found: none confirmed within this key-handling path after tracing encoding and find-bar routing.
- Future acceptance observations (not tests): with scrollback populated and normal screen active, Shift+PageUp/PageDown move by one visible page, clamp at oldest/newest content, cancel any glide, and do not deliver bytes to the child; verify aliases and confirm Ctrl/Alt variants retain their existing child semantics.
