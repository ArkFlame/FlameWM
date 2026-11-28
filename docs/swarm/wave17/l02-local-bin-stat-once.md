# l02-local-bin-stat-once
STATUS: OPEN

~/.local/bin entries are statx'd about 6 times each at startup (docs/STARTUP_STATX.md). Find the startup path that probes executables (rg is_executable, metadata, exists near PATH walks in flamewm-applications, flamewm-wm session code and flamewm-integrations-linux) and make each directory listed once and each candidate statted once (cache per startup in the owning module). Test with a counting fs seam.

Cite a concrete .vendor/ precedent (path + choice). Each production fix gets a unit test. No visual change. Read docs/STARTUP_STATX.md first.

## Result
