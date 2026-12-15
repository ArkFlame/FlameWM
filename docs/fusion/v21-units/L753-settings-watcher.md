V21-OPEN
# L753 platform settings watcher polling

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol exists. No builds/tests/git. Smallest coherent change only (under ~40 changed lines). Do NOT change signatures/return types of shared fns, tested comparators/ordering, routing/caches, constants, key semantics; no new Cargo deps; no startup-time connections; no cross-cutting counters; never touch flamewm-render-x11 or damage logic; no whitespace-only edits or rewording. Write file:line evidence BEFORE editing. If no safe gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-platform: settings file watcher: if it polls with a fixed interval, check for an inotify helper already in the workspace (rg inotify) and use it only if it is a dependency already; else record.

## Source evidence before edits

- `crates/flamewm-platform/src/services/settings_persist.rs:1-10, 185-263`: the settings persistence worker waits on its command channel or a pending write debounce; it does not watch or poll a settings file.
- `crates/flamewm-platform/src/settings/persist.rs:70-79`: metadata and file reads are confined to persistence handling; no watcher or fixed polling loop.
- `crates/flamewm-platform/Cargo.toml`: platform crate has no inotify dependency.
- `Cargo.toml:17` and `crates/flamewm-wm-x11/Cargo.toml:11`: workspace pins `inotify` and only `flamewm-wm-x11` declares it as a dependency.
- `crates/flamewm-wm-x11/src/window_config.rs:146-188`: existing `watch_rules` is an inotify/calloop watcher for `window-rules.conf` owned by the X11 WM; it is not a platform settings file watcher and is not an existing platform helper.

## Result

- Status: partial; no production defect was found in the assigned settings watcher path.
- Files changed:
  - `docs/fusion/v21-units/L753-settings-watcher.md`: records source evidence, scope finding, blocker, and future acceptance observations.
- Blockers: `flamewm-platform` has no settings file watcher or fixed-interval polling loop to replace. The existing inotify watcher is WM-specific and the platform crate does not depend on `inotify`; reusing it would require a new dependency/integration, which is outside this mission.
- Next worst problem found: none established in this bounded watcher scan; no watcher exists to assess further.
- Future acceptance observations (not tests): if an external settings-file reload feature is later introduced, it should react to file replacement/write events, filter the exact settings path, handle watcher errors/overflow, and avoid polling while idle.
