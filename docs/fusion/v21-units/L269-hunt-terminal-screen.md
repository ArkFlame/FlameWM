V21-DONE
# L269-hunt-terminal-screen

## Ownership
May edit crates/flamewm-terminal/src/screen.rs. Re-read before each edit; Edit only, never Write/delete an existing source file; never revert committed code. A called fn MUST exist: grep first.

## Mission
Defect hunt in crates/flamewm-terminal/src/screen.rs. Read the whole file first. Find THREE concrete defects (edge case, redundant per-frame work, stale state, unchecked index/arithmetic, missing error path), fix each with an Edit, cite file:line and failing input.

## Evidence

Source-only hunt. Each defect was confirmed against the current file and fixed with an Edit; nothing was compiled or tested.

1. `screen.rs:608-614` (`put_char`): unchecked index/arithmetic. `char_width` was used unclamped, so in a one-column grid (reachable through `resize`, which clamps `cols` to 1) a two-cell glyph indexed the spacer past the line end (`line[col + 1]`, out of bounds for a one-cell line) and, in insert mode, computed `cols - width` (usize underflow). Failing input: `Screen::new(1, 1, 0)`, print `日`. Fixed by clamping the width to `self.cols`: the glyph is stored in one cell without a WIDE/SPACER pair.
2. `screen.rs:997-1014` (`csi` CHA `G`/`` ` ``, CHT `I`, CBT `Z`): stale state. Unlike CUU/CUD/CUF/CUB/CNL/CPL these cursor motions left `wrap_next` set. Failing input: on an 80-column screen fill to the last column (wrap pending), send `"\x1b[5G"`, print `x`; `x` wraps to column 0 of the next line instead of landing at column 4. Fixed by clearing `wrap_next` in all three arms.
3. `screen.rs:1050-1068` (`csi` DCH `P`, ICH `@`): redundant per-frame work. The loops called `Vec::remove`/`Vec::insert` once per cell, each shifting the rest of the line, so a full-width DCH/ICH was O(cols^2) cell moves (`CSI 1000 P` at column 0 of a 200-column line). Fixed with one `drain` + `resize` (DCH) and one `copy_within` + `fill` (ICH), both O(cols) with the same result.
4. `screen.rs:1130-1143` (`esc c`, RIS): stale state. The reset replaced `Screen` and dropped `scrollback_drops` to 0, although the field is documented as only growing (absolute indices renumber) and `CSI 3 J` increments it when clearing the same ring. Failing input: capped scrollback at `scrollback_drops() == 3`, then `ESC c` reads 0, so the index space appears to move backwards. Fixed by carrying the count over and incrementing it, like `generation`.

## Status

Landed (source-only). Four defects fixed in `crates/flamewm-terminal/src/screen.rs`; no build, clippy, test or runtime verification was run (the parent owns builds).

## Files changed

- `crates/flamewm-terminal/src/screen.rs` - width clamp for wide glyphs, `wrap_next` reset on CHA/CHT/CBT, O(cols) DCH/ICH, monotonic `scrollback_drops` across RIS.

## Blockers

None in source. Verification is deferred.

## Next worst problems found

- Height shrink in `resize` drains the primary grid into scrollback using `self.row`, which is the alternate cursor while the alt screen is active, and pushes into a scrollback that `scrollback_len()` hides in alt mode (`screen.rs:390-412`).
- DECSC/DECRC (`Saved`, `screen.rs:27-33`, `742-759`) do not save origin mode, so `CSI ?6 h` survives `ESC 8`.
- `CSI ?1049 l` after `CSI ?47 l` hits the early return in `switch_alt` and never restores the cursor saved by `1049 h`.
- `push_history` (`screen.rs:280-290`) is an unused private helper kept alive by `#[allow(dead_code)]`.

## Future acceptance observations (not tests)

- One-column grid: a wide glyph occupies one cell without WIDE/SPACER and does not panic; after growing to two columns the pair is written correctly.
- Wrap-pending cursor plus `CSI n G`/`I`/`Z`: the next glyph goes to the new column, not the next row.
- `CSI n P`/`@` on a long line: same text as the old per-cell loops for n = 1, n = cols and n > cols.
- Capped scrollback plus `ESC c`: `scrollback_drops()` never decreases.
