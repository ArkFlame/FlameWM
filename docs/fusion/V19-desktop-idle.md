# V19 desktop idle and obscured costs (source audit)

Scope: `crates/flamewm-desktop/src/**` excluding `widgets/**` and `downloads.rs` (read-only there).
Method: source reading only. No build, no test, no run. Every claim below is from the cited lines.

## Verified already correct (no change needed)

- Obscured gating of projection: `main.rs:482`, `main.rs:586-603`, `main.rs:642-652` skip `refresh_all`
  and marquee/drag/widget flush work while `widgets::is_obscured` is true. `widgets/lifecycle.rs:21`
  defines it as the combined coverage/game-mode verdict, so game mode is covered too.
- Rescan deferred while obscured: `refresh_if_changed` (`refresh.rs:458`) runs only from `refresh_all`,
  which is skipped when obscured. The `dirty` flag stays armed and one rescan runs on uncover.
- Deadlines cleared when obscured: `main.rs:611-616` clears `marquee_wake` and suspends downloads;
  `widgets/lifecycle.rs:62-66` and `widgets/mod.rs` poll (`:90-91`) clear the widget wake;
  `sampling.rs:41-49` clears per-widget due times.
- Pointer-busy pacing never leaves a past deadline armed: `main.rs:1063-1081` clamps skipped slots to the
  next run instant (the zero-timeout spin fix already in place).
- Sticky persist: `sticky.rs:137-148` clears `wake` when a save is taken; `flush_persist_if_due` runs
  unconditionally (`main.rs:656`), so a past-due save is consumed, never spun on. Failed saves back off
  (`sticky.rs:153-159`).
- Drop dialog progress: `drop_dialog.rs:605-616` consumes the progress deadline on every flush, so
  `progress_due` cannot stay in the past.
- Wallpaper: no slideshow or timer exists in the desktop crate. The loader worker blocks on a condvar
  with no timeout (`wallpaper_loader.rs:371-377`). Mean publish is generation-gated
  (`refresh.rs:141-170`). Settings projection returns early when obscured (`refresh.rs:270`).
- Icon fallback raster is cached once and cloned cheaply (`icon_raster.rs:17-33`; fields are `Arc`).
- Idle flush turn is cheap: `refresh_all` (`refresh.rs:238-259`) is an atomic swap plus dirty checks when
  nothing changed.

## Trimmed in this change (output-identical)

- `slots.rs:145-175` `apply_ready_icons`: the per-batch `Vec<DesktopItemKind>` snapshot of the model is
  removed. The kind of slot `index` is now read with `model.items().nth(index)` only when a slot expects
  the completed key. The model is not mutated inside the loop, so the value is identical. A batch that
  matches no slot now allocates nothing. Gain is small; the change is safe.

## Findings left for follow-up (not provably output-identical, or outside scope)

1. `main.rs:946-992` and `refresh.rs:458-480` (inotify to rescan): there is no time debounce. Each
   reactor turn that drains a non-empty inotify burst, while visible, runs one full
   `rescan_with_grids` (directory read) plus `refresh_launchers`. A long `cp -r` or unpack into the
   desktop folder therefore costs one rescan per reactor wake. Coalescing in time would change when
   items appear, so it is a product decision. Risk: UI lag vs CPU during large writes.
2. `refresh.rs:529-568` `refresh_launchers`: rebuilds a fresh `BTreeMap` and clones every launcher
   `PathBuf` key on every rescan. Only touched launchers are restatted, so the cost is allocation and
   clone per launcher, O(launchers) per rescan. Avoiding it needs owned-key reuse with a changed API.
3. `projection.rs:468` `project_drag_ghost_icon_scaled`: copies the full RGBA raster (`to_vec`) each
   time the drag ghost is synced. Active only during an icon drag, not idle. A cached faded variant keyed
   by icon key would remove it.
4. `refresh.rs:214-223` `refresh_icon_theme`: while `icon_theme_pending` is set, each non-obscured turn
   calls `apply_icon_theme`, which clones the theme chain and calls `request_theme_change`. The worker
   dedupes with `in_flight` (`icon_service/resolver.rs:244-250`), so the cost is one Vec clone and one
   atomic per turn until the rebuild installs. Bounded; could be gated by a rebuild-in-flight flag.
5. `widgets/sampling.rs:115-131` (out of scope, read only): the Second tick wakes once per second while
   visible. This is the intended clock cadence; it is not a spin. Noted for the widgets owner.
6. `main.rs` profiler timer (`main.rs:333-346`) is registered only when profiling is enabled. No idle
   cost by default.

## Risks

- Trim 1 relies on `model.items()` order being stable within one turn. It is a read-only iterator over
  the same model, so this holds.
- Findings 1 and 2 would need behaviour decisions and tests before any change.
- Nothing was built or run. Compile and test evidence is pending the owner's gate.
