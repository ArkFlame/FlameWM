V21-DONE
# L805 assistant input editing

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol exists. No builds/tests/git. Smallest coherent change (under ~50 changed lines, 2 files max). Do NOT change signatures/return types of shared fns (private ones too), tested comparators, constants, existing key semantics, error-arm lists in match statements you do not fully understand; no new Cargo deps; never touch flamewm-render-x11, damage logic, or ui/shell/flamewm.css; no whitespace-only edits or rewording. Write file:line evidence BEFORE editing and explain why the change is correct. If no safe gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-assistant: input box editing keys (Home/End, Ctrl+Left/Right, Ctrl+Backspace, Ctrl+A); reuse the text-edit helper of other apps if present (rg word_left delete_word); wire missing keys only.

## Evidence before edits

- `crates/flamewm-assistant/src/model.rs:431-462`: key decoder recognized only submit/newline/cancel/backspace/insert; no cursor/edit commands. Repository grep found no reusable `word_left`/`delete_word` helper.
- `crates/flamewm-assistant/src/lib.rs:94-95, 725-763`: input was a `String`, printable text appended, and Backspace popped the last scalar; key dispatch is the production input path.
- `crates/flamewm-ui-x11/src/lib.rs:102-108`: existing key event carries key name, modifiers, and text; no contract change needed.
- `.vendor/LordOS-main/apps/monitor/Processes.jsx:100`: unrelated reference contains Ctrl+Backspace only for a process action, not a text-edit precedent. No applicable licensed text-edit reference found.
- Route: `flamewm-source-first` and `flamewm-rust-systems` loaded; `lean-code` and `no-adhoc-scripts` loaded. Source-only implementation; compilation/testing prohibited by handoff.

## Status

Landed source edit. The composer now tracks a UTF-8 byte-boundary cursor, supports Home/End, Ctrl+Left/Right, Ctrl+Backspace, and Ctrl+A clear, and inserts/backspaces at the cursor. Voice transcription inserts at the cursor and submit resets it. Model picker consumes the additional commands without changing its behavior.

Changed paths:
- `crates/flamewm-assistant/src/model.rs`: decode editing keys and provide Unicode-aware word-boundary helpers.
- `crates/flamewm-assistant/src/lib.rs`: wire cursor-edit commands through composer input.

No build, test, run, or runtime verification performed (prohibited). Future acceptance: exercise ASCII and multibyte text, empty/boundary cursor positions, whitespace-separated words, all requested shortcuts, voice insertion, model-picker keyboard ownership, and submit/reset; compile and run focused tests only when authorized.

Next: static integration review by parent; validate source with authorized checks later.
