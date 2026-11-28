# j06-duplicate-fns
STATUS: PARTIAL

Search for near-identical helper fns across crates (rg for fn names that appear in 3+ crates: clamp, lerp, atomic write, xdg dir, parse_hex, hash_str) and merge up to 5 into the owning crate; update callers.

Cite a concrete .vendor/ precedent (path + choice) in the Result. Each production fix gets a unit test. No visual change.

## Result

STARTED
`crates/flamewm-api/src/safe_config.rs:222` | Atomic-write candidate; equivalence not established | No production edits (UNBUILT) | Merge may alter replacement semantics.
`crates/flamewm-settings-core/src/xdg_applications.rs:453` | Atomic-write candidate; equivalence not established | No production edits (UNBUILT) | Merge may alter replacement semantics.
`crates/flamewm-terminal/src/suggest.rs:385` | Atomic-write candidate; equivalence not established | No production edits (UNBUILT) | Merge may alter replacement semantics.
`.vendor/kensaku-master/src-tauri/src/agent/connect.rs:435` | Atomic replacement helper has regression coverage | Choice: retain explicit semantics and test coverage rather than merge unverified implementations | No production change.

PARTIAL: No production changes or tests/build commands; candidate implementations were not proven equivalent, so no merge was safe.
