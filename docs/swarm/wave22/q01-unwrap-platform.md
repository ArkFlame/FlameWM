# q01-unwrap-platform
STATUS: OPEN

Crate crates/flamewm-platform/src (175 panic-prone hits in docs/PANIC_PROFILE.md): fix the runtime-reachable ones.

First rg to confirm each hit is NON-test code (not inside #[cfg(test)] mod) and reachable from runtime input; skip provably-infallible ones. Replace with typed handling (Option/Result, log once with stage/cause/blast_radius), one unit test per fix, max 12 fixes. Cite .vendor/ precedent or say none. Never run cargo/git; mark edits UNBUILT; re-read each file right before editing; keep edits compile-safe (small, exact).

## Result
