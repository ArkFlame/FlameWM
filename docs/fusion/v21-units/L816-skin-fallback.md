V21-OPEN
# L816 skin theme fallback

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol exists, and guard every arithmetic (no usize underflow, no stale indices). No builds/tests/git. Smallest coherent change (under ~40 changed lines, 2 files max). Do NOT change signatures/return types of any fn, tested comparators, constants, existing key semantics; do NOT edit ui/*.html that the render-compiler pins by size; no new Cargo deps; never touch flamewm-render-x11, damage logic, or ui/shell/flamewm.css; no whitespace-only edits, rewording, or new cursor/state fields that other code paths must keep in sync. Write file:line evidence BEFORE editing and why it is correct. If no safe gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-skin: verify a missing or invalid theme/skin file falls back to the default instead of erroring the shell; fix in the loader error arm only.

## Evidence

- `crates/flamewm-skin/src/lib.rs:1-19` exposes static skin-token modules and `DEFAULT`; it has no file/theme loader or error arm.
- Search of current crate sources for skin loading found no theme-file loading path in `flamewm-skin` or `flamewm-shell`.
- No relevant vendor loader precedent was available in the discovered `.vendor` file list.
- No source defect matching the mission was found; no production source edit was safe.

Status: partial
Files changed:
- `docs/fusion/v21-units/L816-skin-fallback.md` — recorded source evidence and blocker.
Blockers: The assigned `flamewm-skin` crate defines static tokens only; no missing/invalid-file error arm exists in inspected current paths.
Next worst problems found: None established; no skin-file loading path was identified to evaluate.
Future acceptance observations: Locate the current skin-file loader/error arm and verify missing and malformed files both select `flamewm_skin::DEFAULT` without a shell-fatal error.
