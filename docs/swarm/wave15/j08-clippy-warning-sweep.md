# j08-clippy-warning-sweep
STATUS: PARTIAL

Read /tmp/claude-1000/r4.txt (release build warnings) and fix every compiler warning in crates (unused imports, dead code) by deleting or using, no allow() additions.

Cite a concrete .vendor/ precedent (path + choice) in the Result. Each production fix gets a unit test. No visual change.

## Result
PARTIAL

| File:line | Finding | Change | Risk |
| --- | --- | --- | --- |
| `crates/flamewm-ui-core/src/glass.rs:565` | Unused `glass_blur_px_from_settings` import | Removed import; UNBUILT | None expected; no behavior changed |
| `crates/flamewm-integrations-linux/src/icon_service.rs:15` | Unused `Write` import | Removed import; UNBUILT | None expected; no behavior changed |
| `crates/flamewm-shell-core/src/tasks.rs:8` | `Rect` import used only in tests | Moved `Rect` import into test module; UNBUILT | None expected; test compilation unverified |

PARTIAL — Vendor precedent: `.vendor/nox-main/README.md:10` states its source is private; no applicable Rust import/dead-code precedent is present in `.vendor/`, so no vendor implementation was copied. The three lint-only changes have no behavior to unit-test; existing module tests were not run. Remaining warnings from `/tmp/claude-1000/r4.txt` include `temp_name`, `GPU_ENV`, and warnings in `flamewm-wm-x11`; the brief permits at most three production edits, so the sweep is incomplete. No build or test commands were run as instructed. No visual change is expected.
