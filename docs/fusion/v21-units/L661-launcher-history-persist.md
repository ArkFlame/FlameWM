V21-DONE
# L661 wire launcher history to recents persistence

You MAY and MUST edit crates/flamewm-shell/src/launcher.rs (and callers). Re-read before each edit; grep every fn you call and every caller. No builds/tests/git. No new Cargo deps; no per-call allocation in hot paths; do not change tested constants/orders (test launch_history_is_most_recent_first_and_bounded at launcher.rs:709 must keep holding). Write file:line evidence BEFORE editing.

## Mission
crates/flamewm-shell/src/recents.rs (new, commit b0268566d) provides Recents::{push,load,save} and default_path(). launcher.rs already keeps an in-memory launch history. Find where history is created and where a launch records into it. (1) Seed the history lazily from Recents::load(default_path()) on first creation (one small file read, acceptable once); (2) after a launch records, persist off the UI thread using the existing background/aux mechanism in flamewm-shell (rg thread::spawn, aux_pool, worker); if none exists use a single std::thread::spawn per launch (launches are rare). Keep the in-memory list as the source of truth and bounded by RECENT_LIMIT. Append Status, changed paths, next; V21-DONE only if code landed.

## Evidence
- `launcher.rs:31-44, 54-63, 194-207`: launcher state held session-only recent IDs; `open` is the natural once-per-state lazy load, and `note_launch` updates bounded most-recent-first order.
- `app/launcher_session.rs:27-33, 169-194`: open calls `LauncherState::open`; launch calls `note_launch` before enqueueing the real launch action.
- `recents.rs:17-23, 25-36, 38-64, 67-75`: bounded MRU push; load expects oldest-to-newest file lines and reconstructs newest-first; save atomically writes newest-first; default path resolves XDG state/HOME.
- `rg` of `crates/flamewm-shell/src` found worker threads but no shared auxiliary pool for this small persistence operation. `.vendor/**` has no relevant launcher-history persistence precedent; no vendor mechanism was used.

## Delivery
- Status: landed (source-only; uncompiled and untested).
- Files changed:
  - `crates/flamewm-shell/src/launcher.rs` — lazily load persisted launcher recents on first open, preserve bounded in-memory MRU behavior, and save a snapshot on a worker thread after each recorded launch.
  - `docs/fusion/v21-units/L661-launcher-history-persist.md` — record source evidence and completion state.
- Blockers: none.
- Next worst source-confirmed problem: concurrent save workers share the `.tmp` sibling path in `Recents::save`; rapidly repeated launches can race during persistence. A serialized/latest-generation save mechanism should be considered if this becomes a demonstrated concern.
- Future acceptance observations (not tests): first open restores at most eight IDs in newest-first order; launching moves the chosen ID to the front and persists a bounded list without blocking the UI; repeated opens do not reread the file.
- Reference provenance: none used; no relevant `.vendor` reference was found.
