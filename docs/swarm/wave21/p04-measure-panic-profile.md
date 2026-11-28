# p04-measure-panic-profile
STATUS: OPEN

Write scripts/measure-panic-profile (bash only, no python, no sleep polling): rg counts of non-test unwrap()/expect(/panic!/unreachable!/todo! per crate under crates/*/src excluding tests.rs, tests/ and #[cfg(test)] files, output a sorted table and a total as JSON; document in docs/PANIC_PROFILE.md with the top 10 crates. Reuse an existing scripts/ helper if one exists (ls scripts first).

Cite a .vendor/ precedent or say none exists. Pure moves keep behavior identical; include_bytes/include_str paths need one more ../ per subdirectory. No visual change. Never run cargo; mark edits UNBUILT.

## Result
