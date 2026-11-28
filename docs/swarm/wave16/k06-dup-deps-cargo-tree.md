# k06-dup-deps-cargo-tree
STATUS: OPEN

Read Cargo.lock and list crates present in two versions (grep name lines appearing twice); pick up to 3 where aligning one workspace pin removes the duplicate without code change, edit root Cargo.toml [workspace.dependencies] only if the pinned version already exists in Cargo.lock (do not change Cargo.lock); record evidence.

Cite a concrete .vendor/ precedent (path + choice). Each production fix gets a unit test. No visual change.

## Result
