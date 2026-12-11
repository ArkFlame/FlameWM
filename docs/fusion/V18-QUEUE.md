# V18 queue (status: DISCOVERY|READY|WRITING|REVIEW|INTEGRATION|LANDED-UNBUILT|PARTIAL-UNBUILT|BLOCKED|NO-CHANGE-SOURCE-EVIDENCE)

| ID | Pri | Area | Owner | Status | Output |
|---|---|---|---|---|---|
| G01-G28 | P0 | gaming scout done (V18-scout-gaming.md); F1 panel veto and F3 borderless admission already exist as opt-in flags (FLAMEWM_SCANOUT_IGNORE_PANEL, FLAMEWM_SCANOUT_BORDERLESS_COVER); defaulting them is a policy change needing hardware proof, so NO source change | integrator | NO-CHANGE-SOURCE-EVIDENCE (F6 callback-vs-vblank timestamp: instrument-only candidate) | scanout_overlay_veto.rs, drm/events.rs |
| G15-G18 | P0 | frame lifecycle scout done; scene-skip dirty clear fixed (drm/mod.rs ~2576) | integrator | LANDED-UNBUILT (test owed; doc fix mod.rs:31-41 owed) | drm/mod.rs |
| H01-H15, S01-S09 | P0/P1 | hover scout done (V18-scout-hover.md). H02/H11 F3 pending-hover flushed before LEAVE_NOTIFY: LANDED-UNBUILT. F4, F5, F7 LANDED-UNBUILT (reviewed by reading). READY next: F1 dock region paint, F2 per-owner hover flag | integrator | PARTIAL-UNBUILT | render-x11 event_loop.rs |
| W01-W10, T01-T05, A01-A05 | P1 | widgets idle scout done (see V18-scout-widgets.md); first check: Wayland set_obscured callers | unassigned | READY | desktop widgets, task-manager |
| E01-E05 | P1 | Explorer live marquee: Tab band_begin/update/cancel/release (symmetric-difference rows, base frozen at press), 11 tests written not run | integrator | LANDED-UNBUILT (risks: each band-row crossing runs a full app.project(); press now clears selection at once; external-change check is a length compare; Ctrl-additive hook unused) | flamewm-explorer lib.rs, app/input.rs, main.rs |

Next: when a scout reports, assign a writer per confirmed finding (disjoint paths), then an independent reviewer.
| A01 | P3 | finder placeholder tick paints while obscured (V18-scout-idle.md F1; shared Rc<Cell<bool>> set by the Visibility event, skip paint when obscured, repaint on uncover) | unassigned | READY (low value, open window only) | flamewm-finder lib.rs |
| A03 | P3 | dock_bounce stale after dock hidden (V18-scout-idle.md F2) | dock writer (shell app/dock.rs) | READY | flamewm-shell app/dock.rs |
| T01-T05 | P1 | terminal scout done (V18-scout-terminal.md); writer assigned for T1,T2,T5 | native agent | WRITING | flamewm-terminal wake.rs, main.rs, app.rs |
| START-GHOST/WIDGETS/DOCK-REGION | P0/P1 | scouts and writers running | native agents | WRITING/DISCOVERY | see agents |
| W-OCC | P1 | widgets never learn of a Wayland fullscreen cover: only X11 VisibilityNotify reaches set_obscured (main.rs:489). Needs compositor to mark the desktop X window hidden/iconic + render-x11 to map it to Visibility{obscured}. Writer found no widget-side fix. | unassigned | READY (compositor+render-x11) | wm-wayland scene.rs/occlusion, render-x11 event_loop |
| W-TICK | P1 | custom widget clock placeholders tick per minute not per second | widgets writer | LANDED-UNBUILT | flamewm-desktop widgets |
| START-GHOST | P1 | region path traced, no stale-pixel mechanism found by reading (V18 scout); likely backdrop snapshot or surface split. Needs runtime A/B with FLAMEWM_RENDER_REGION=0 + FLAMEWM_DEBUG_PLAN=1 (deferred: no runs authorized) | deferred | DEFERRED-RUNTIME | render-x11 window_backdrop/surface_backdrop |
| T1/T2/T5 | P1 | terminal: flood commits paced to one per FRAME with dirty flag (final state always flushed), background-tab output no longer projects, same-size Resized no repaint | terminal writer | LANDED-UNBUILT | flamewm-terminal wake.rs, app.rs, main.rs; unverified: same-size Resized expose recovery, Settings view return projects |
| E-REV | P1 | cancel restores pre-press selection; Release now ends the band at the release point (both UNBUILT). OPEN: verify Release routing during a grab | unassigned | PARTIAL | flamewm-explorer app/input.rs |
| G-DIRTY | P0 | scene-skip dirty guard extracted to scene_skip_may_clear_dirty with tests (UNBUILT) | done | LANDED-UNBUILT | wm-wayland drm/mod.rs |
| E-REV2 | P1 | Escape/FocusLost now cancel the band (UNBUILT). OPEN root cause: render-x11 event_loop.rs:320 fires Motion without Button1Mask check and FOCUS_OUT/unmap never clear interaction.active/pointer_button (lost release keeps dragging) | unassigned | READY | render-x11 events/event_loop.rs |
