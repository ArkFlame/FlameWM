# V19 settings dict audit

Status: PARTIAL. Proposal item 3 (shared dict, no clone on hit) is implemented in `flamewm-control-wire` as `WireValue::SharedDict(Arc<WireDict>)` via `settings_dict_shared` (uncommitted, not compiled or tested). Items 1 and 2 need `flamewm-platform` and `change_generation` work outside the wire crates, and are not blocked, only not yet started.

## Where the dict is built

- `crates/flamewm-control-wire/src/encode.rs:28` `settings_dict(&SettingsSnapshot) -> WireDict`. Not in the owned scope. Owned scope (`flamewm-settings-core/src/**`) contains no `settings_dict` and no `change_generation`.
- `build_settings_dict` (encode.rs:18) copies every `(key, value)` of `snapshot.values` into a new `WireDict` via `setting_wire_value` (encode.rs:681) and `key.clone()`.

## Current mechanism (encode.rs:5-41)

A single-entry thread-local cache `SETTINGS_DICT_CACHE` holds `(SettingsSnapshot, Arc<WireDict>)`.

- Hit path: `cached == snapshot` is still a full deep compare of every key and value, then `Arc::clone` hands out the shared dict. No map copy.
- Miss path: `snapshot.clone()` deep-copies the snapshot into the cache, then `build_settings_dict` builds the dict once, and the `Arc` is stored and returned.
- Callers encode via `WireValue::SharedDict`. `settings_dict` (owned) still clones on return, because the cache keeps one handle.

The deep compare remains O(n) per call. Item 2 below (generation key) would remove it.

## Callers (all read-only consumers of the returned dict)

- `flamewm-control-wire/src/signal.rs:129` `SettingsSnapshotChanged` signal.
- `flamewm-control-wire/src/reply.rs:34` and `:37` (reply path).
- `flamewm-control-dbus/src/lib.rs:1186` (D-Bus argument).
- Tests in `flamewm-control-wire/src/tests.rs` and `encode.rs:748+`.

Each caller only encodes the dict into a wire value. None needs an owned copy beyond that.

## Snapshot producer (per signal, outside owned scope)

`flamewm-platform/src/services/settings.rs:107` `SettingsService::snapshot()`:
- `to_api_snapshot(self.store.current())` builds a fresh full `BTreeMap` every call.
- `snapshot.values.extend(self.derived.clone())` clones the derived map every call.

So a settings publish costs: full snapshot build, derived clone, cache deep compare, cache snapshot clone, dict build, and dict clone on return.

`change_generation` (settings.rs:30, 93-98) advances only on real mutations and is already exposed (`host.rs:531`). It is the cheap key the wire cache could use, instead of the deep compare.

## Proposed fix (for the owner of encode.rs and settings.rs)

1. `settings.rs::snapshot()`: use `extend(self.derived.iter().map(|(k, v)| (k.clone(), v.clone())))` or keep derived in the same map, so no `self.derived.clone()` of the whole map. Keep `snapshot()` returning an owned value, since `SettingsSnapshot` is owned API.
2. `encode.rs`: key the cache by `(revision, change_generation)` instead of comparing full content. This needs `change_generation` threaded into `ControlSignal::SettingsSnapshotChanged` or a `settings_dict_for(generation, &snapshot)` variant. The `revision` alone is not enough, as the existing comment says, because derived keys change without a revision bump. Keeping `change_generation` in the key preserves the gate semantic.
3. Return `Arc<WireDict>` or build the dict once per signal and move it into the `WireSignal`, so the hit path does not clone the dict.
4. Only cache the dict when a consumer needs it more than once per generation. Signal and reply paths each build once.

Per-key or per-section change tracking would be the larger change and is not needed for the first cut: the dict is small (tens of keys) and the cost is dominated by repeated full builds and clones, not by key count.

## Risks

- Changing the cache key from content to generation is only safe if every mutation of what `snapshot()` merges bumps `change_generation`. `load_text`, `apply`, derived updates and scale/panel adoptions must all bump it (they do per the field doc; verify in `apply` before relying on it).
- `ControlSignal` and `SettingsSnapshot` are public contract types in `flamewm-api` and `flamewm-control-core`. Adding a field to the signal changes the contract and must be logged in VERIFY-REAL-REGRESSIONS.md.
- Nothing here was compiled or tested (per instruction). Items 1 to 3 need a build by the owner.

## Owned-scope result

No `settings_dict` or `change_generation` symbol exists in `crates/flamewm-settings-core/src/**` or `crates/flamewm-control-core/src/settings*.rs`. Nothing in owned scope can remove the deep compare. The clone on hit was removed by item 3 (see Status).
