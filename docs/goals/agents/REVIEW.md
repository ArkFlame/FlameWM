# Role REVIEW (a different agent than the author)
Read BRIEF.md. Input: worktree name and author report. Read `git log -p main..kab/<NAME>` and the issues named.
Assume it is wrong. Check: does it fix the reported symptom (not a neighbour of it)? types, borrows, imports,
features, every call site and struct literal, existing tests, clippy pedantic, edge cases (empty, huge, unicode,
non-UTF-8 paths, hotplug, restart, two outputs), X11 and Wayland parity, tradeoff, security, weakened tests.
Fix defects with a commit in that worktree. Report under 40 words: CLEAN or what you fixed.
