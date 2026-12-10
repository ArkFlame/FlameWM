# V13 queue
P0 OPEN. R01-R30 lanes per handoff. Status below.
- 0.2.44 (570331db0) building; async fence + pacing hold default OFF.
- READY: R02 first-bad bisect via git ancestry a357d323a..HEAD on drm/*, frame_pacing, redraw, handlers; R05 same-frame submit on fence ready; R08 wake ownership audit; R12 pageflip stall window; R16 scene-cache false no-damage; R21-R23 fake-KMS tests.

## R04/R05 design (scout, static): same-frame fence submit, no smithay patch needed
- smithay (third_party/smithay/src/backend/drm/compositor/mod.rs): render_frame:1706 drops any held next_frame; next_frame kept at :2410; queue_frame:2433 consumes it (EmptyFrame if gone); IN_FENCE_FD exported by smithay at queue time (build_planes :771-774).
- drm/mod.rs Watch arm (2746-2771) already preserves next_frame. The fault is on_render_fence (1398-1435) and the 2 s guard (1481-1493): both call arm_fence_repaint -> fresh render_frame -> drops the held frame -> new fence (starvation).
- Fix (opt-in behind FLAMEWM_ASYNC_FENCE=1 until hardware-proven): on signalled fence call out.compositor.queue_frame(collect_feedback) directly (copy success arm 2784-2797); EmptyFrame -> repaint; guard fires -> try queue_frame first. Cancel the watch on reset_state/reset_buffers/clear. Grep every render_frame caller for a watched output.
- STATUS: READY, owner primary (drm/mod.rs). 0.2.44 default (bounded legacy wait) confirmed responsive by user.

## Marquee XWayland scoped damage (scout, static)
- Chain: flamewm-render-x11 app/damage_plan.rs+images.rs (X11 uploads) -> XWayland commit -> handlers.rs:466-494 invalidate_commit -> redraw.rs:78-86,221,237-241 SurfaceLocalPixels -> RepaintScope::Scene -> request_paint() = SceneDamage::Full; request_paint_in (redraw.rs:246) has NO callers.
- Fast path blocked during drag: redraw.rs:1013-1021 game_fast_path_overlay_clear refuses while marquee visible.
- Design (opt-in FLAMEWM_SCOPED_PIXEL_PAINT, default off): same-size root-surface content commits -> request_paint_in(rect+CLIENT_OVERFLOW_MARGIN) + exempt marquee from overlay_clear when ring slice unchanged; fallback Full. Tests per scout plan. Unverified: xwayland-satellite hop; whether Desktop window is managed (window_for_surface).
- STATUS: READY, owner primary (handlers.rs/redraw.rs/frame_pacing.rs).
