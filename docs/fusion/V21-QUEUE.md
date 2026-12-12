# V21 queue

Pool d9a78f64ee (started 2026-12-12): lane luna = openai/gpt-6-luna cap 10, lane subq = opencode/subq-savant-1.4-free cap 10 (used only when Luna hits a limit). Units: docs/fusion/v21-units/L01..L10 (marker `V21-OPEN`, closed to `V21-DONE`).
Ownership: one writer per path; parent owns Cargo manifests, wire enums, registries, mod hubs and git. Hub requests land in `docs/fusion/v21-units/<unit>.hub.md`.

## Ready briefs (next after a slot frees; see V21-HANDOFF section 11 for IDs)
1 U07 responsive popovers; 2 U08 hover/focus/selection grammar; 3 N07 hidden/enterprise Wi-Fi; 4 B06 BT audio handoff; 5 A04 meter/test/boost;
6 H09 Start ghost; 7 H10 other hover surfaces; 8 T06 graphs/details; 9 S04 settings worker; 10 E04 explorer I/O+thumbs;
11 P03 terminal idle/history; 12 G01 widgets/taskbar stats; 13 G02 gaming compositor work; 14 G04 IPC/reactor dedup; 15 G05 GameMode follow-ups (exclusion refresh, Abandoned quota stuck, unknown-journal-record per-record retention);
16 calendar/time boundaries; 17 notifications/OSD lifecycle; 18 Alt+Tab thumbnails lifecycle; 19 icon/theme/font cache; 20 X11 property query batching; 21 clipboard bounded I/O; 22 lock surface lifetime.

## Pending push ledger
Remote main = bac1497a3 (v0.2.48). Every V21 commit is local until a source-only route exists. Pre-push hook runs `cargo fmt --check` + `python3 -I tools/architecture_guard.py`; the guard is a verification script and is NOT authorized in this phase, so V21 commits stay local (blocker recorded).

## Checkpoint 2026-12-12T23:58:21Z
Landed (local, UNBUILT/UNTESTED): audio popup pitch, finder paint keys, bluetooth path/ids, notification stale actions, reactor EINTR/deadline/timeline, rubber comment. Reverted: NM reply.rs hunks (multi-hint reject, strength error, state map).
Pool d9a78f64ee: briefs through L246; L236-L246 hunts queued/running. Open: V20 resource_facts/runner quota-lease diff (needs review), L167, L192/L199 r2 results.
