# V35 checkpoint (campaign ID, not an app version)
Base: HEAD ec7449d7b, 607 commits ahead of origin/main, nothing pushed (pre-push hook runs cargo fmt + architecture guard, both forbidden in source-only phase). Tree clean apart from two untracked user files. All work SOURCE-REVIEWED / UNBUILT / UNTESTED. Providers: Claude native Explore scouts only.

## Workers (base ec7449d7b)
- S1 lock-screen lifetime/wake scout (inherited from V34, running)
- S2 Extract Here cleanup data-loss (explorer/archiver)
- S3 cross-device move data-loss
- S4 Settings D-Bus UI-thread writes
- S5 Finder scope fs checks + desktop hotplug call graph

## Landed / rejected
(none yet in V35; V34 record in V34-CHECKPOINT.md)

## Landed
- Trash restore fallback (`flamewm-explorer/src/trash.rs` `restore`, InvalidInput arm, filesystems without RENAME_NOREPLACE): the check-then-`fs::rename` could replace a file created at the destination after `unique_destination`. Files now publish via `fs::hard_link` (EEXIST never replaces; bounded retry with a fresh unique name, same `RESTORE_ATTEMPTS`), then the stored copy is removed; a directory (link fails) keeps the old plain rename. Risk: if `remove_file(stored)` fails after the link, the error is returned and the entry exists twice (no data lost). Test debt: restore fallback onto a name that appears between check and publish keeps both files. UNBUILT/UNTESTED.

## Rejected / held (scouts 2026-12-18, base 856e8fc1c)
- Extract Here in-place discard (`archive.rs:225-247`): `discard_in_place_output` `remove_dir_all`s each top-level name on cancel/failure after an absence check done once at choose time; a user-created same-named folder in the window is deleted. Only data-preserving fix needs `extract_once` to return created top-level paths on error (archiver API change, `flamewm-archiver extract.rs`/`sevenz.rs` `moved`). HELD: next slice, two crates. Leaving the partial tree in place instead would regress the common cancel UX.
- Cross-device move (`jobs.rs:484-523`): ordering is safe (stage, verify counts, park source, NOREPLACE publish, delete parked); verification is counts only (same-size rewrite during copy not detected); `.flamewm-part-*` survives a crash between park and publish with no startup sweep. HELD: content hashing costs a second read; needs a product call.
- Settings: crate makes no D-Bus calls itself; discrete writes go through `ControlTransport::call` (10 s timeout) on the UI thread (`app_impl_1.rs:790`, `app_impl_2.rs:667`, `app_impl_1.rs:1983`). Off-thread design = `SettingsWriter` modelled on `DragWriter` with reply-channel rollback; sync tests (`controller/tests/display_modes.rs:84`, `accessibility.rs:140`, `settings-core/src/tests.rs:978`) assert state right after `handle_action`, so this needs a build window. HELD.
- Finder scope palette: ~14 `is_dir` stats per paint in `@` mode (`palette.rs:133`, `paint.rs:252,319`, `state.rs:351,381,389`), row cache disabled for `Mode::Scopes` (`paint.rs:302`). Cache-at-mode-entry design held for the live-FS concern. NEXT candidate.
- Desktop hotplug: flush closure uses startup `surface` (`main.rs:604`); wallpaper loader and window fixed at startup. Needs window resize + loader swap; verify on two monitors. HELD.
- Lock: display-on retry 250 ms with no backoff (`run/idle.rs:84-94`) is deliberate; password not cleared at idle is a product call. HELD.

- Extract Here in-place (`flamewm-explorer/src/archive.rs` `extract_here`): replaces the HELD entry above. When the destination policy picks the archive's own folder, the archiver now extracts into a private hidden `.flamewm-extract-<pid>-<nanos>` folder (job-owned); on success `publish_staged` moves each top-level item with `rename_into(.., replace=false)` (NOREPLACE), numbering ` (2)`... on a name that appeared meanwhile, with a free-name plain-rename fallback where NOREPLACE is unsupported; on failure/cancel only the staging folder is removed, so a user's same-named folder is never deleted. A publish error leaves the remainder in staging (no deletion). `discard_in_place_output` kept (pinned by tests, `allow(dead_code)` outside tests). Risks, unverified: archiver accepts a not-yet-existing dotted dest and creates it (it creates its own dest by its documented rule); `extract_here` still returns `dir`; the explorer watcher may briefly list the hidden folder; the 7z rollback path now targets staging. Test debt: cancel with a user-made same-named folder keeps it; success leaves no `.flamewm-extract-*`; collision at publish yields `name (2)`. UNBUILT/UNTESTED.
