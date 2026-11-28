# q05-unwrap-switcher-thumbs
STATUS: OPEN

crates/flamewm-wm-x11/src/wm/switcher_thumb_x11.rs (35) and switcher_thumbs.rs (17): verify which are non-test, fix runtime ones.

First rg to confirm each hit is NON-test code (not inside #[cfg(test)] mod) and reachable from runtime input; skip provably-infallible ones. Replace with typed handling (Option/Result, log once with stage/cause/blast_radius), one unit test per fix, max 12 fixes. Cite .vendor/ precedent or say none. Never run cargo/git; mark edits UNBUILT; re-read each file right before editing; keep edits compile-safe (small, exact).

## Result
