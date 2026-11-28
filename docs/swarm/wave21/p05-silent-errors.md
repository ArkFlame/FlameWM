# p05-silent-errors
STATUS: PARTIAL

rg 'let _ =' and '.ok();' discarding Results in non-test code of crates/flamewm-session-core, flamewm-applications, flamewm-integrations-linux; for up to 10 where the error is a real failure (file write, spawn, IPC send), log once via the existing RepeatLog or eprintln with stage/cause/blast_radius format used elsewhere; each with a unit test where practical.

Cite a .vendor/ precedent or say none exists. Pure moves keep behavior identical; include_bytes/include_str paths need one more ../ per subdirectory. No visual change. Never run cargo; mark edits UNBUILT.

## Result
PARTIAL
crates/flamewm-session-core/src/display_order.rs:78, ignored cleanup failure after write failure, logs non-NotFound cleanup error, UNBUILT; risk cleanup may still leave temporary preference file
crates/flamewm-session-core/src/display_order.rs:86, ignored cleanup failure after rename failure, logs non-NotFound cleanup error, UNBUILT; risk cleanup may still leave temporary preference file
PARTIAL: No relevant precedent found in `.vendor/`; existing local error-format examples were used. Checks not run as prohibited; broader discarded Results remain unaddressed.
