# FlameWM V0.0.26 SIMPLIFY & FUSE checkpoint

## Identity
- Root: `/run/media/linsaftw/SDD/GitHub/ArkFlame/flamewm-webrender`, branch `main`.
- Base/HEAD at start: `fb155e21f` (`perf(start): open-path projections share borrows, 5->3 passes`), 0 commits ahead of `origin/main` (last push EXIT:0 through `fb155e2`).
- Release baseline: `0.2.48` in `Cargo.toml` (intact; not the version of the unvalidated source cohort).
- Model policy: default configured subagent model; new subagent calls OMIT the model override (user instruction supersedes V25 Ember-only). Already-running V25 workers keep ownership and are not cancelled.

## Live ownership at start (V25 carry-over)
- ACTIVE V25-04bs: `crates/flamewm-explorer/src/view.rs` (sort comparator cost) - reserved.
- ACTIVE V25-06bg2: `crates/flamewm-shell/src/app/start_view.rs` + `crates/flamewm-shell/src/async_projection/start_view.rs` - reserved.

## Ready queue (V26)
- R01/F01: wallpaper/image shared bytes, one producer (wallpaper_loader + shell wallpaper consumers + image-core).
- R02/D01: one archive planning/extraction pipeline (explorer archive.rs + archiver plan API).
- R03/A01: canonical UI document transaction + layout memo/scratch ownership (surface_runtime + render-core document/layout/engine).
- R04/I01: Task Manager sampler lifecycle consolidation into one typed owner.
- H01: D-Bus match/registration off the reactor critical loop.
- E01: capture frame lease/buffer ownership (frame-source).
- G01: lock first-paint: defer nonessential wallpaper/metadata without delaying auth or lock surface.
- J01: notification center delta projection, no repeated text allocation.
- C03: X11 high-frequency property/reconciliation roundtrip batching.
- F03: imageviewer async decode generations and cancellation on fast navigation.
- G02: child/service lifecycle unification around existing handles.
- H03: app catalog/MIME/launch canonical cache and invalidation.
- I02: terminal row cache ownership (after V25-10cs/cv landed).
- J02: shared popup frame/controls across app popups.
- C01: canonical frame/window map/unmap/flight transition (after recent V25 ordering fixes).

## Landed V26 units
- (none yet)

## Deferred validation debt (do not edit tests this phase)
- remote-fs `tests/shim_end_to_end.rs:50,83` Chunk consumers may need `extend_from_slice` after `Arc<[Entry]>` pages; `tests/real_host.rs:21` reportedly works via Deref (verify later).
- archiver `tests/listing_extract.rs:171` cancellation fixture may need revised expectations if final rename wins before cancel.
- Earlier V23/V24 fixture debt in their ledgers.

## Landed V26 units (source-only, UNBUILT/UNTESTED)
- R02: archiver extract reuses verified Listing (e5f536a)
- R03: canonical change result + retained layout buffers (2da1a6e)
- R04: SamplerLifecycle owner (cf0c405)
- J01: notification focus patches cached view (b617f42)
- G01: lock first frame solid, wallpaper deferred (610aa50)
- E02: frame lease RAII release (b54f108)
- F03/F03b: superseded prefetch not cached; cancellable active load (68011c1, 991275e)
- C03/C03b/C03c: batched client-list publish across manage/focus/configure (3fb4157, d9c6b4c, 044ff75)
- H03/H03b: canonical catalog, duplicate OnceCell removed (a12ff9d, 195da0b)
- C04: no full present after painted slide redraw (d40eb5e)
- R01: wallpaper shares memo raster Arc (d1f5cfe)
- F04: icon binding one-lock validation (013243e)
- R02c: zip single-open plan+extract (6835d54)
- G02: child pipe ProcessState owner (456fbac)
- A01: flex bases scratch pool in Engine (4327833)

## Deferred fixture debt (do not edit tests)
- crates/flamewm-render-core/src/layout/tests.rs:476 Engine literal needs flex_bases/flex_depth fields after A01.
- crates/flamewm-render-core/src/layout.rs:513 literal was updated (granted file); no assertion changed.

## Segment 2 (pushed through fb155e2 + local stack, all UNBUILT/UNTESTED)
- Landed: ROM/RAM/audio/dbus/lock/wm/render layout chains per git log. Latest local commits lead origin/main while workers hold files.
- Deferred fixtures: render-core layout/tests.rs Engine literal (flex_bases/flex_depth); power.rs inline tests (test_provider, invalidation) reference removed fields; power_profiles.rs fixture; client.rs:246 frame_mapped initializer; workspace_state frame_mapped_delta_tests bool helper.
- Ownership collisions resolved: R03c and C04b2 overlapped app/mod.rs+render.rs; combined diff committed once (115718b) after both returned.
- Not fixed (structural): decode reduced-bytes into Shared (single-owner already), archive tar single-read (contract-blocked), terminal/notification text move (borrow limits).

## Segment 2 (V26 continuation, all UNBUILT/UNTESTED)
- Landed source slices across all 10 lanes: WM startup scan pipelining + batched publishes + frame_map/FrameMap owner + grab/flight/minimize lifecycle; Wayland dmabuf cache fencing + cursor demotion/reprobe + backdrop sampler gate; render-core layout memo/change marks/Viewport owner + text cache hashers; render-x11 exact expose/region damage + cache-valid skip + checked overlay geometry; lock first-frame wallpaper deferral + probe cache owner; Explorer incremental filter/path indexes + cancel sort + worker death + archive plan/zip single-open + rollback; remote-fs cancel/cache/replay/upload/EOF hardening; clipboard INCR ownership/deadlines/abort echoes + xdnd session/deadline/re-entry; screenshot capture pool/latches/encoder/truncation/undo bound; settings single-pass search + keyed sections + equal-revision settle skip; applications launch coalescing + canonical ids; TM sampler lifecycle owner + proc walk binary search + paint caches; dbus async match ack + no-reply gating; finder margin/index/pool.
- Remote: pushed repeatedly EXIT:0; last reported HEAD in this ledger may trail actual origin/main (verify with git).
- Deferred fixtures: layout tests Engine literal; client.rs frame_mapped literal; power/power_profiles test fields; RegionInput cache_valid literals; shim_end_to_end Chunk consumers; listing_extract cancel expectation; reactor wake tests stripped.
- Structural no-gap closes: tar single-read contract-blocked; decode reduced bytes single-owner; notification text ownership borrow-limited; Viewport scratch caller-retained design reported.
