V21-DONE
# L774 explorer status bar selection size

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol exists. No builds/tests/git. Smallest coherent change only (under ~50 changed lines). Do NOT change signatures/return types of shared fns, tested comparators, routing/caches, constants, existing key semantics, or move logic between functions; no new Cargo deps; never touch flamewm-render-x11 or damage logic; no whitespace-only edits or rewording. Read ./FLAMEWM_V0.0.21_UI_REFERENCE.html relevant part before UI edits. Write file:line evidence BEFORE editing. If no safe gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
Explorer status text: when files are selected, show total size of selected files if the entry sizes are already in the model and the status builder is a single function; one change, cached in the existing status cache key if any.

Evidence before edit: `crates/flamewm-explorer/src/app/projection.rs:176-188` caches count text by `(total, selected)`; `:415-438` updates count during rubber-band selection only when selection count changes; `:697-705` builds the normal status projection. `crates/flamewm-explorer/src/lib.rs:83-95` stores `Entry.size` and marks incomplete metadata with `facts_pending`; `:266-288` stores selected paths and listing. `crates/flamewm-explorer/src/view.rs:247-256` defines count wording. The UI reference has no `status-count`, `selected size`, or `Explorer` match; no directly applicable vendor Explorer status precedent was identified in the bounded `.vendor/**` source scan. Routes loaded: `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-reference-mining`, `no-adhoc-scripts`.

## Status
Landed. `crates/flamewm-explorer/src/app/projection.rs` — status count now appends the human-readable total size of selected files, uses known model sizes only, and keys cached text on that total; rubber-band swaps refresh the label even when selection count is unchanged.

Blockers: none for source-only implementation; compilation/runtime behavior is unverified by instruction.

Next worst source-confirmed issue: selected-size calculation scans the listing during each status projection, which may be costly for large directories.

Future acceptance observations (not tests): selecting one/multiple files displays their summed size; selecting directories alone shows no file-size total; pending file facts do not show a partial total; metadata completion updates it; rubber-band transitions between equally sized selections keep the correct displayed total; long labels do not obscure other status-strip content.
