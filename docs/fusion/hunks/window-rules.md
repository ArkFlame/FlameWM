# Hunk: KWin-style window rule matching

New module: `crates/flamewm-window-core/src/rules.rs` (pure, no backend wiring, tests inside).
Ported from `.vendor/kwin-master/src/rules.cpp` and `rules.h`. Not compiled or run (no cargo under this job).

File: crates/flamewm-window-core/src/lib.rs (not owned by this task)

Register the module, between `monitor` and `strut` to keep alphabetical order:

```rust
pub mod monitor;
pub mod rules;
pub mod strut;
```

Name check: `rules` does not clash with the existing `window_rules` module (app-id-only
rules, first-match-wins, file format `app = ...`). Both can coexist; the backend chooses one.

REEMIT NEEDED: none (no TS mirror).

## Backend inputs still to plumb (not done here)

- `title`: X11 `WM_NAME`/`_NET_WM_NAME`, Wayland `xdg_toplevel.title`.
- `role`: X11 `WM_WINDOW_ROLE`; Wayland has no role, pass `""`.
- `window_type`: X11 `_NET_WM_WINDOW_TYPE` via `WindowType::from_net_atom`; Wayland xdg-toplevel is
  `Normal`, so only popups/layer surfaces map to other types.
- `transient`: X11 `WM_TRANSIENT_FOR`; Wayland xdg-toplevel `set_parent` is non-null.
- `app_id`: already available (`WM_CLASS` instance on X11, `app_id` on Wayland).

## Semantics kept from KWin (see module docs)

- All set matchers are ANDed; an unset matcher takes no part.
- Text modes: Exact, Substring, Glob (regex not ported, Glob replaces `RegExpMatch`).
- Per action field, the first matching rule that mentions the field decides it:
  `Force` sets and stops; `Apply` sets only at creation and stops; `DontAffect` stops with no value.
- Not ported: client machine, tag match, and the `Rules` setting-persistence/`discardUsed` path.

## Open follow-up

- The TOML shape for these rules (role, title mode, types, transient, Set policies) is not in
  `flamewm-api::rules` yet. Add it there before settings can drive `resolve`.
