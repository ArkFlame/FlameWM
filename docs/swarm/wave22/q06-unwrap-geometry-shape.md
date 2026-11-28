# q06-unwrap-geometry-shape
STATUS: OPEN

crates/flamewm-wm-x11/src/frame/geometry_shape.rs (20) and flamewm-ui-x11/src/surface_runtime.rs (9).

First rg to confirm each hit is NON-test code (not inside #[cfg(test)] mod) and reachable from runtime input; skip provably-infallible ones. Replace with typed handling (Option/Result, log once with stage/cause/blast_radius), one unit test per fix, max 12 fixes. Cite .vendor/ precedent or say none. Never run cargo/git; mark edits UNBUILT; re-read each file right before editing; keep edits compile-safe (small, exact).

## Result
