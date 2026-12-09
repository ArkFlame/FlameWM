# CPU campaign agent registry (2026-12-07)

Feature → session → ownership → status. Sessions are native OpenCode subagents; `continue` uses the recorded sessionID. Ownership is disjoint for writers; scouts are read-only.

| Feature / lane | Session | Owned paths | Status |
| --- | --- | --- | --- |
| baseline/perf harness | ses_dad339912ffel5XHA2GFk20ER3 | scripts/perf*, crates/flamewm-profiler, docs/perf-loop logs | active |
| desktop marquee / 8.2 / 8.4 | ses_dad336f8fffe9kmsqfGAjhC3Rs | crates/flamewm-desktop/src/** | active |
| UI document diff / 8.7 | ses_dad334227ffeOAhcHhsulrq5fS | flamewm-ui-document, ui-layout-core, ui-core | active |
| render-core damage / JAY-02 transform | ses_dad31db48ffeLXdskLCY2OsN1D | render-core model/damage, lower, layout, paint, glyphs | active |
| X11 render / JAY-02 batching / LABWC-06 | ses_dad331c8dffeU9uJuuXWjIFh7p | flamewm-render-x11/src/app/** | active |
| Wayland commits / 8.1 / LABWC-02/04 / SWAY-04 | ses_dad32f6f0ffetCb7kVWaINNZxl | wm-wayland handlers.rs, state/redraw.rs, state/mod.rs | active |
| DRM / JAY-03/06/07 / GAMESCOPE / LABWC / SWAY | ses_dad32c65dffedxyEDDqSgCbEiE | wm-wayland drm/**, render/**, frame_pacing, resize_pacing | active |
| XWM / GAMESCOPE-01 / SATELLITE | ses_dad329d19ffeHnBH0ahC9oTXJn | wm-wayland/src/xwayland.rs | active |
| native X11 / LABWC-05/06/08 / SWAY-05 / 8.8 | ses_dad326f37ffevyaHCpGlWJCQWb | flamewm-wm-x11/**, flamewm-x11-desktop/** | active |
| reactor/IPC / SATELLITE-06 / 8.4 / 8.7 | ses_dad324b92ffeGH0KDAAjGwVotM | reactor, dbus-reactor, control-*, integrations-*, platform | active |
| shell / 8.5 blur / LABWC-06 | ses_dad322578ffeMprLGESxQw4NwY | flamewm-shell/** | active |
| apps / 8.7 | ses_dad320506ffe7stJy26OhGeZtX | explorer, finder, terminal, assistant, taskmgr, weather, usage, settings, etc. | active |
| ui-x11/image caches | ses_dad31b4d4ffeLqzrw7FHrLrafg | flamewm-ui-x11, image-core, ui, skin, ribbons | active |
| upstream Jay | ses_dad342f04ffeT4fazNfB5eIBM5 | read-only .vendor/jay @ 26cca10 | complete |
| upstream Gamescope | ses_dad34091bffeubptZE8TOJveUr | read-only .vendor/gamescope @ 4c506b0 | complete |
| upstream Labwc+Sway | ses_dad33e940ffem0S8ME3IRQAGO1 | read-only labwc @ c6a55f3, sway @ c320345 | complete |
| upstream XWayland Satellite | ses_dad33c1adffeuTAxXoEcfpvLzo | read-only satellite @ 6f6b617 | complete |

| JAY-01 Vulkan feasibility | ses_dad2bb46affe10b29TAMz6e2Xj | read-only | complete (canonical REJECTED in FEATURE-MATRIX.md) |
| JAY-04 multi-GPU feasibility | ses_dad2b83aeffeFX4V2esOlORJku | read-only | complete (canonical DONE; wiring cited in FEATURE-MATRIX.md) |
| JAY-05 DMA-BUF lifecycle | ses_dad2b56c0ffeVbt3RThMgZwYeK | wm-wayland/src/dmabuf.rs | complete (canonical DONE; scanout feedback wired) |
| LABWC-08 Wayland input / SWAY-05 | ses_dad2b2f39ffeimHg3Fl2RnsjQ3 | wm-wayland/src/input/**, cursor.rs, pointer_stats.rs | complete (canonical DONE; LIVE-MATRIX.md) |
| whole-codebase scout | ses_dad2b09d4ffeyJ1j774Dt9E9xq | read-only | active |
| visual regression | ses_dad2ae0b2ffem5Q2mruZLB7xMv | evidence only under .agents/runtime/perf-visual | active |

| Rust allocation specialist | ses_dad2a6387ffe8x9lHAAehwl6Hj | api/session-core/window-core/desktop-core/conversion-core/xsettings/lock/imageviewer/remote-fs/debug | complete |
| compatibility specialist | ses_dad2a3565ffeZpn6eymEzPoZXw | read-only, cached images only | complete |
| independent reviewer | ses_dad27f847ffeooGDgMHzYs67E5 | read-only | active |
| SWAY-03 transactional updates | ses_dad21d916ffepVV56KfkLR5uyo | wm-wayland state/mod.rs, focus.rs, control/** | complete (`GEOMETRY_ACK_TIMEOUT`, state/mod.rs:39) |
| SATELLITE-04 rootless XWayland | ses_dad21b0e0ffeDkozg9SxSYmjV8 | wm-wayland/src/xwayland.rs | complete (`note_lifecycle` xwayland.rs:324, `lifecycle_transition` 658) |
| 8.3 global surface updates | ses_dad218b14ffegJm9s2P25S39SI | wm-wayland handlers.rs, state/redraw.rs | complete (`CommitPixels`, handlers.rs:408) |
| 8.6 smart damage cost model | ses_dad2160f0ffeX3s46qTCh37n53 | render-core damage.rs/tests, render-x11 damage_plan.rs | complete (`choose_damage_strategy`, damage.rs:236; `plan_damage_paint`, render.rs:369) |
| COSMIC-01 fullscreen scanout flags | n/a (discovery wave 0.2.24) | wm-wayland drm/mod.rs | complete (DONE/wired: `frame_flags` overlay bit drop + pure unit test; hardware unverified) |
| KWIN-01 opaque-covered culling | n/a (discovery wave 0.2.24) | read-only vendor/Smithay evidence | complete (canonical REJECTED: no `render_elements!` hook, no `DamageSet` mutation, helper reverted) |
| benchmark / runtime evidence 0.2.24 | n/a (discovery wave 0.2.24) | docs/perf-loop/evidence/** | complete (matched verdict: no defensible gain; DRM preflight: capability only, presentation BLOCKED) |

Next slots: two independent post-integration rescans, final reviewer passes, release build.
