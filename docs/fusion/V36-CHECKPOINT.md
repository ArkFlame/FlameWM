# V36 checkpoint (campaign label, no application version bump)

SOURCE-REVIEWED / UNBUILT / UNTESTED. Source-only phase continues (no builds, tests, app runs, lint/format tools, packaging).

- Start: branch `main`, HEAD `3fbb16add` plus V35 notes, 1300 commits ahead of `origin/main`, nothing pushed. Dirty: only two untracked user files (left alone). Push blocked: `.githooks/pre-push` runs `cargo fmt --all -- --check` and `python3 -I tools/architecture_guard.py`, both forbidden in this phase.
- Handoff: `FLAMEWM_V0.0.36_HANDOFF.md` read once; the 120-item catalog is a discovery queue, not a claim of 120 missing features. Inventory format per item: `F-ID | backend | status | source paths + functions | user entry + consumer | decision | commit or skip reason | deferred runtime scenario`.

## Workers (base 3fbb16add)
| ID | Role | Brief | Paths claimed | Status |
|---|---|---|---|---|
| a6cd5335 | A scout | F001 Wayland idle lock trace | read-only | running |
| ad449f64 | B scout | F002 Settings blocking writes trace | read-only | running |
| aaf33a05 | C scout | F004 watcher overflow + F008 cross-device move | read-only | running |

## Inventory (updated as items are verified)
(empty: first results pending)
