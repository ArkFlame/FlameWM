# p03-split-canary-scenarios
STATUS: OPEN

Split the largest file in crates/flamewm-x11-canary/src (find with wc -l) by scenario group into a scenarios/ subdirectory, files under 600 lines, pure move, scenario list in cli.rs unchanged.

Cite a .vendor/ precedent or say none exists. Pure moves keep behavior identical; include_bytes/include_str paths need one more ../ per subdirectory. No visual change. Never run cargo; mark edits UNBUILT.

## Result
