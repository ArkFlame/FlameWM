V21-DONE
# L593 finder open with ctrl-o folder

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders; no new Cargo deps; no startup-time connections; no per-call allocation in hot lookup paths; do not add cross-cutting counters/generations across many mutators; do not change which item is shown first or hijack existing navigation keys; no bare printable-key bindings. Write exact file:line evidence of the gap into the unit file BEFORE editing. If after bounded reading (max 6 files) no gap exists, record what you read and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-finder: if Ctrl+O opens the selected entry's containing folder duplicating Shift+Enter is not wanted, skip; instead check Alt+1..9 quick-open of the Nth result and implement if absent using activate on index via existing selection setter.

## Evidence before edit
- `crates/flamewm-finder/src/keys.rs:92-99`: Ctrl/Alt key modifiers return `None`; no Alt+digit command exists.
- `crates/flamewm-finder/src/input.rs:50-62`: commands dispatch Open/Reveal but no nth-result activation.
- `crates/flamewm-finder/src/state.rs:359-374, 509-519`: `select(position)` updates selected result and preview; `activate_selected()` activates that selected item.
- `.vendor` search for KDE kickoff `MouseHandler.qml` found no local file; no reference precedent was available.

## Status
- Landed source change; not compiled or tested, as required.
- `crates/flamewm-finder/src/keys.rs`: maps Alt+1..9 (also keypad 1..9) to zero-based quick-open commands, excluding Ctrl/Shift combinations.
- `crates/flamewm-finder/src/input.rs`: selects and activates the requested existing result; out-of-range indexes do nothing; overlays retain their existing input gating.
- Blockers: no local KDE kickoff reference found; no runtime or compile verification permitted.
- Next worst source-confirmed problem: none established in the bounded six-file review; further Finder review needed to identify one.
- Future acceptance observations: exercise Alt+1..9 on populated and short result lists, keypad digits, absent results, modifier combinations, preview selection updates, and each overlay; confirm the intended result opens and nonmatching shortcuts remain unaffected.
