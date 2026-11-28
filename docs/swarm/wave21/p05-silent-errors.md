# p05-silent-errors
STATUS: OPEN

rg 'let _ =' and '.ok();' discarding Results in non-test code of crates/flamewm-session-core, flamewm-applications, flamewm-integrations-linux; for up to 10 where the error is a real failure (file write, spawn, IPC send), log once via the existing RepeatLog or eprintln with stage/cause/blast_radius format used elsewhere; each with a unit test where practical.

Cite a .vendor/ precedent or say none exists. Pure moves keep behavior identical; include_bytes/include_str paths need one more ../ per subdirectory. No visual change. Never run cargo; mark edits UNBUILT.

## Result
