# q05-unwrap-switcher-thumbs
STATUS: DONE

crates/flamewm-wm-x11/src/wm/switcher_thumb_x11.rs (35) and switcher_thumbs.rs (17): verify which are non-test, fix runtime ones.

First rg to confirm each hit is NON-test code (not inside #[cfg(test)] mod) and reachable from runtime input; skip provably-infallible ones. Replace with typed handling (Option/Result, log once with stage/cause/blast_radius), one unit test per fix, max 12 fixes. Cite .vendor/ precedent or say none. Never run cargo/git; mark edits UNBUILT; re-read each file right before editing; keep edits compile-safe (small, exact).

## Result
STARTED

| File:line | Finding | Change | Risk |
| --- | --- | --- | --- |
| `crates/flamewm-wm-x11/src/wm/switcher_thumb_x11.rs:76-335` | All 35 unwrap/expect matches are inside `#[cfg(test)] mod tests`; production capture paths at lines 22-73 already use typed `Option` propagation. Not reachable from runtime input. | None; tests remain unchanged. | None introduced. |
| `crates/flamewm-wm-x11/src/wm/switcher_thumbs.rs:25-43,185-485` | All panic-style `expect`/`unwrap` matches are test-only. Production `unwrap_or` conversions at lines 38 and 41 are bounded by the scale formulas and fallback to the corresponding max dimension; they are not panicking unwraps and are provably infallible. Runtime capture caller is the typed `Option` flow in `switcher_thumb_provider.rs:130-160`. | None; no runtime fix warranted. | None introduced. |
| `.vendor/` | No relevant KDE/Xfce/Smithay thumbnail error-handling precedent found. | None. | No production edit to build. |

PASS No non-test panic-style unwrap/expect is present in the named files; the runtime capture path already handles failure through `Option`. No production edits or tests were needed. UNBUILT: no code edit was made; no build or test command was run, as prohibited by the brief.
