# p04-measure-panic-profile
STATUS: DONE

Write scripts/measure-panic-profile (bash only, no python, no sleep polling): rg counts of non-test unwrap()/expect(/panic!/unreachable!/todo! per crate under crates/*/src excluding tests.rs, tests/ and #[cfg(test)] files, output a sorted table and a total as JSON; document in docs/PANIC_PROFILE.md with the top 10 crates. Reuse an existing scripts/ helper if one exists (ls scripts first).

Cite a .vendor/ precedent or say none exists. Pure moves keep behavior identical; include_bytes/include_str paths need one more ../ per subdirectory. No visual change. Never run cargo; mark edits UNBUILT.

## Result
| File:line | Finding | Change | Risk |
| --- | --- | --- | --- |
| `scripts/measure-panic-profile:41` | Existing helper profiles binary size/RSS and already owns the requested path. | Added `source` mode; retains existing modes and prints sorted crate counts plus complete JSON total. UNBUILT. | `rg` counts lexical matches, not reachable panics; files containing `#[cfg(test)]` are excluded. |
| `docs/PANIC_PROFILE.md:1` | No source panic profile documentation existed. | Documented counting scope and top 10 crates; aggregate snapshot total is 633. UNBUILT. | Counts become stale as source changes. |

No relevant KDE, Xfce, or Smithay `.vendor/` precedent exists for this source-counting utility. `bash -n scripts/measure-panic-profile` passed. `bash scripts/measure-panic-profile source | awk 'NR <= 12 || /^\{/'` passed and produced the sorted table, top 10, full JSON, and total 633. No builds or tests were run, as required.

PASS — the requested report and documentation are present, with existing helper behavior preserved; edits remain UNBUILT.
