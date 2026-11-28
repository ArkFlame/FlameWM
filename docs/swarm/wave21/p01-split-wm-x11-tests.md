# p01-split-wm-x11-tests
STATUS: OPEN

Split crates/flamewm-wm-x11/src/wm/tests.rs into topic modules in crates/flamewm-wm-x11/src/wm/tests/ (mod.rs re-exports shared helpers; one file per responsibility, each under 600 lines). Pure move, no test renamed or deleted; list old->new test names count in Result. Update docs/ARCHITECTURE_EXCEPTIONS.toml only if tools/architecture_guard.py scans the old path (rg the path first).

Cite a .vendor/ precedent or say none exists. Pure moves keep behavior identical; include_bytes/include_str paths need one more ../ per subdirectory. No visual change. Never run cargo; mark edits UNBUILT.

## Result
