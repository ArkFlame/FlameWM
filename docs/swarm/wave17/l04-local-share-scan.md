# l04-local-share-scan
STATUS: OPEN

About 406 startup statx go to ~/.local/share (themes/Breeze-Dark/gtk-3.0 8x each, applications, icons). Find who stats these at startup, remove repeated probes of the same path (one stat per path per startup), with a test.

Cite a concrete .vendor/ precedent (path + choice). Each production fix gets a unit test. No visual change. Read docs/STARTUP_STATX.md first.

## Result
