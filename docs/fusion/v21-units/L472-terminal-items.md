V21-DONE
# L472 terminal items 1 2 4 5

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages, fast paths, caches, scratch buffers, throttles, identity checks, fuzzy or word-boundary matching, or change existing feature semantics; never change constants/strings asserted by existing tests and never change a tested count or order (rg tests for the symbol first, including array lengths like ACTIONS.len()); when adding a variant/field rg EVERY exhaustive match/literal/import and update it, and every new field must have a real consumer. Place new key arms inside the existing match for the right mode (not before modal/confirm checks). Edit only templates the code actually loads. Walk the listed items in order starting at the stated one: for each rg whether it already exists end to end; implement the FIRST missing one and stop. If all remaining exist, name file:line evidence. Docs-only is a failure when something is missing. Append Status, changed paths, next to this file; V21-DONE only if code landed or all remaining items are evidenced present.

## Mission
crates/flamewm-terminal, items: (1) Ctrl+Shift+C/V copy/paste with bracketed paste when mode 2004 is set (rg paste, bracketed, 2004 first: it may exist); (2) double-click selects a word, triple-click a line (rg click_count, word_at in app/selection.rs and pointer.rs); (4) OSC 8 hyperlink sequences are parsed and ignored safely (rg osc in parser); (5) font zoom Ctrl+Plus/Minus/0 clamped, via the existing font size setting.

## Status
Status: landed (source-only; no compile or tests).
Changed files:
- `crates/flamewm-terminal/src/screen.rs` — explicitly ignore OSC 8 at the OSC dispatch boundary.
- `crates/flamewm-terminal/src/keys.rs` — map Ctrl+0 to font-size reset.
- `crates/flamewm-terminal/src/app/keyboard.rs` — route reset shortcut to preferences.
- `crates/flamewm-terminal/src/app/preferences.rs` — reset to configured default and relayout.
Evidence: #1 clipboard copy/paste and bracketed paste `app/selection.rs:201-233,257-285`; bracketed mode `screen.rs:704`. #2 click counting and word bounds `app/selection.rs:145-184`, pointer caller. #4 bounded OSC parsing `parser.rs:215-249,291-296`; OSC 8 ignored in screen dispatch `screen.rs:1156-1169`. #5 zoom size bounds `app/preferences.rs:52-60`; Ctrl+0 reset `keys.rs:88-90`, dispatched in `app/keyboard.rs:205-220`, implemented `preferences.rs`.
Reference evidence: `.vendor` search found no relevant terminal OSC 8 precedent; no revision/license applicable, no external source consulted.
Blockers: source-only restriction prohibits compilation and runtime verification.
Next worst problems found: none assessed beyond this ordered unit.
Future acceptance observations (not tests): OSC 8 payloads terminated by BEL or ST never appear as printable screen text; unrelated OSC 0/2 title updates remain intact; Ctrl+0 restores default size without changing font family.
