# l04-local-share-scan
STATUS: PARTIAL

About 406 startup statx go to ~/.local/share (themes/Breeze-Dark/gtk-3.0 8x each, applications, icons). Find who stats these at startup, remove repeated probes of the same path (one stat per path per startup), with a test.

Cite a concrete .vendor/ precedent (path + choice). Each production fix gets a unit test. No visual change. Read docs/STARTUP_STATX.md first.

## Result
STARTED

| File:line | Finding | Change | Risk |
| --- | --- | --- | --- |
| `docs/STARTUP_STATX.md:9` | The measured 406 calls are attributed to `~/.local/share`; it does not identify the caller. `crates/flamewm-desktop/src/files.rs:72-83` only resolves the XDG data home in trash operations, not startup scanning. | No production edit: repository searches did not locate a startup scanner or an applicable vendor precedent, so a deduplication fix and unit test could not be safely assigned. | Root cause remains unresolved; no startup behavior changed. |

No `.vendor/` path demonstrating a relevant local-share scan policy was found. Production edits: none. Source/test verification and runtime checks were not run; this task remains incomplete pending identification of the startup scanner and matching precedent.
