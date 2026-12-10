# V9-E011..E020: DRM multi-GPU routing audit

Static audit of workspace 0.2.38. Product paths below are relative to `crates/flamewm-wm-wayland/src/`; `third_party/` paths are relative to the repository. Line numbers are from the shared checkout during the audit; use the literal context in the hunks when integrating. Routes consulted: source-first, Rust systems, semantic modularization, parallel execution, and runtime evidence. Only this handoff was edited.

## Ranked defects

| Rank | Finding | Evidence and consequence |
| --- | --- | --- |
| 1 · P0 | **One KMS card, not multi-card output routing.** | `drm/device.rs:462–557` elects one scanout GPU; `drm/init.rs:205–218` stores one device, GBM, renderer and `primary_dev`; `drm/outputs.rs:222–231,255–280,310–335` only enumerates/assigns that device's connectors. `drm/mod.rs:2366–2370` routes every frame to that same KMS card. A display wired only to another card has no `OutputSurface`, even when that card renders for the primary. `drm/events.rs:193–209` stops the session on sustained primary loss; a surviving card isn't promoted. Do not treat this as a format-selection bug. |
| 2 · P1 | **Frame-render failure suppresses local retry and can be counted as offload success.** | In `drm/mod.rs:2333–2356,2375–2401`, the non-atomic error arm records failure but returns normally; its caller unconditionally sets `offload_painted` and clears backoff. Only pool renderer *creation* failure sets `offload_failed`. The fence-watch and atomic-test `continue` arms are different: those deliberately decide the output for this pass. Hunk A separates these cases. |
| 3 · P1 | **`DmaBufCopy` has no live caller or consumer.** | `drm/device.rs:311–329` feeds a synthetic `connector == card` fact; `drm/init.rs:119–131,163–168,239–244` uses a startup-local decision and stores the pool, not that plan. `drm/gpu_select.rs:221–234,330–351` downgrades exactly one connector on paper; no production frame reads the route. The copy is not missing: `render/multi_gpu.rs:127–141` delegates to Smithay. Smithay tries direct import in `third_party/smithay/src/backend/renderer/multigpu/mod.rs:1162–1174` and can do CPU readback/upload at `:1429–1498`. The existing generic `Target` error also covers target drawing and CPU upload; neither it nor the queued client-import failure count identifies a failed direct frame transfer. See integration gate D. |
| 4 · P1 | **Secondary-card invalidation is not a wakeup or a cache fence.** | `drm/init.rs:367–395` can drop the pool and secondary handles and then return without requesting paint. `drm/mod.rs:1483–1518` returns early with zero outputs and otherwise refreshes feedback based on CRTC and pixel dimensions, not the pool identity. `render/multi_gpu.rs:311–318,508–549` also invalidates on health loss and replaces the runtime on rebuild; its generation can restart. `dmabuf.rs:265–272,975–999` fences its own epoch, not the pool epoch. This can leave stale offload preference or validate a cached import against a previous pool. Hunk B fences that transition. |
| 5 · P1 | **Scanout preference belongs to the first output on refresh, then leaks through a shared snapshot.** | Startup caches local feedback for each built output (`drm/outputs.rs:738–760`), but refresh uses `surfaces.first()` and only that output gets live offload feedback (`:854–892,918–936`). `dmabuf.rs:593–604,623–649` uses one active output and clears its hint on switch; `handlers.rs:374–386` reads the same snapshot on commits without resolving the target output. Simply iterating the first-output helper would still change `primary_output` on each cache insert and leave existing surface feedback stale until a commit. Follow-up requires output-scoped lookup, removal and publication, not just a loop. |
| 6 · P1 | **Format capabilities describe different things and aren't joined by route.** | `drm/device.rs:94–105,271–287` equates hardware GLES with import and export, while `drm/gpu_select.rs:472–491` checks only those booleans. Actual tables are local Glow imports (`drm/init.rs:194–195`), one selected pool renderer's imports (`render/multi_gpu.rs:144–157,321–330,382–391`), and each KMS surface's plane pairs (`drm/outputs.rs:742–754,922–935`). `dmabuf.rs:295–308,339–353` correctly intersects exact `(fourcc, modifier)` pairs, but the offload caller doesn't apply the live modifier rung, unlike the local caller. Neither intersection proves render export to target import on that pair. Hunk C aligns the two feedback paths without confusing a direct-scanout tranche with a transfer table. |
| 7 · P2 | **Device-node identity and advertised fallback differ.** | `drm/device.rs:86–105,125–129,175–181` matches primary-card `dev_t` values exactly, including the override: a sibling render-node path can be valid and still miss. `render/multi_gpu.rs:324–329,451–478` uses card keys for pool selection and hands one to the offload feedback path as `main_device`, whereas `dmabuf.rs:790–802` derives the local main device from EGL's render-node path. Default DRM feedback installs no secondary sampling tranche. Keep physical-card, renderer-node, and KMS-node IDs separate; if offload advertises a format local Glow cannot import, the local fallback is not guaranteed to preserve that client buffer. |
| 8 · P2 | **Queued imports are outputless; the first allocated format is an anchor, not a route.** | `drm/mod.rs:928–940,1527–1553` assigns the same KMS card to every candidate and chooses one anchor `Fourcc`. Each actual frame does use its own output copy format (`:2366–2370`), so do not replace that with the anchor. `dmabuf.rs:1017–1040` uses one optional pool renderer and only attempts it for a known, different node. `third_party/smithay/src/wayland/dmabuf/mod.rs:1215–1218` tags the buffer only if it has a usable node hint. An unknown origin is not evidence that the buffer is local; an import rejection is not proof of a destination-specific copy failure. |

The first-output lookup in `Drm::paint` immediately before `dump_offscreen` is for the opt-in diagnostic dump, not a production render-route input. `drm/outputs.rs:762–768` makes a first-output cursor policy choice; keep it separate from format/route recovery.

## A. `drm/mod.rs`: keep the local fallback on a failed offload frame

These are literal replacement hunks (anchor text, not line-numbered patches). Keep the inner fence-watch and atomic-test `continue` statements. A failed render is not a reason to invalidate the whole pool: no connector-specific or device-wide classification exists at this call site yet. Keep the existing creation-failure handling and count backoff success only on a queued offload frame.

```diff
@@ render_and_record, match result
                                 }
                             }
+                            true
                         }
                         Err(error) => {
@@ render_and_record, non-test error
                             eprintln!(
                                 "flamewm-wayland: render failed on {}: {error}",
                                 out.output.name()
                             );
+                            false
                         }
                     }
@@ draw_pass, borrowed offload renderer
                         if !offload.is_empty() {
-                            render_and_record!(&mut renderer, &offload);
-                            offload_painted = true;
+                            let queued_before = queued.len();
+                            offload_painted = render_and_record!(&mut renderer, &offload);
+                            offload_queued = queued.len() != queued_before;
                         }
@@ draw_pass, declare before the offload renderer borrow
             let mut offload_painted = false;
+            #[cfg(feature = "multi-gpu")]
+            let mut offload_queued = false;
@@ draw_pass, after the borrow
-            // A painted offload frame clears the rebuild backoff; a failed one records it (and invalidates).
+            // Only a queued offload frame clears the pool's rebuild backoff.
             #[cfg(feature = "multi-gpu")]
-            if offload_painted {
+            if offload_queued {
                 self.gpu.note_offload_success();
             }
```

## B. `drm/mod.rs`: fence dependent state when the live pair changes

Apply these with the companion `dmabuf.rs` and `drm/init.rs` hunks below. The reset restores the local default snapshot **and** retires cached pool imports. It does not synchronously resend feedback to existing surface objects; that belongs to the output-scoped publication follow-up. Note the pool route before `refresh` and after it: `GpuRuntime::build` starts a new generation counter, so comparing generation alone is insufficient. Membership changes invalidate even when a replacement pool chooses the same pair.

```diff
@@ paint, before accessing the pool
-        if fail_pending_when_gated(gate, || state.fail_pending_dmabufs())
-            || self.surfaces.is_empty()
-        {
+        if fail_pending_when_gated(gate, || state.fail_pending_dmabufs()) {
+            return;
+        }
+        if self.surfaces.is_empty() {
+            #[cfg(feature = "multi-gpu")]
+            if self.surface_signature != 0 || self.gpu.offload_pair(self.primary_dev).is_some() {
+                self.surface_signature = 0;
+                self.gpu.invalidate();
+                self.render_nodes.clear();
+                crate::dmabuf::reset_drm_route_feedback();
+            }
+            state.fail_pending_dmabufs();
             return;
         }
@@ paint, replace the topology hash
-            let signature = self.surfaces.iter().fold(0u64, |hash, out| {
-                let mode = out.output.current_mode();
-                hash.wrapping_mul(33)
-                    .wrapping_add(u64::from(u32::from(out.crtc)))
-                    .wrapping_add(
-                        mode.map_or(0, |mode| (mode.size.w as u64) << 32 | mode.size.h as u64),
-                    )
-            });
+            use std::hash::{Hash, Hasher};
+            let mut signature = std::collections::hash_map::DefaultHasher::new();
+            self.primary_dev.hash(&mut signature);
+            for out in &self.surfaces {
+                u32::from(out.connector).hash(&mut signature);
+                u32::from(out.crtc).hash(&mut signature);
+                out.generation.hash(&mut signature);
+                out.output.current_transform().hash(&mut signature);
+                out.output
+                    .current_mode()
+                    .map(|mode| (mode.size.w, mode.size.h, mode.refresh))
+                    .hash(&mut signature);
+            }
+            let signature = signature.finish().max(1);
             let first_signature = self.surface_signature == 0;
             let changed = self.surface_signature != 0 && signature != self.surface_signature;
             self.surface_signature = signature;
+            let old_pair = self.gpu.offload_pair(self.primary_dev);
             render::multi_gpu::refresh(
@@ paint, after refresh returns
-            // The offload tranche needs the pool's render node, so it is installed once the pool exists
-            // and again whenever the surface set changes (audit S3).
-            #[cfg(feature = "multi-gpu")]
-            if first_signature || changed {
+            if changed || old_pair != self.gpu.offload_pair(self.primary_dev) {
+                crate::dmabuf::reset_drm_route_feedback();
+            }
+            if first_signature || changed || old_pair != self.gpu.offload_pair(self.primary_dev) {
                 outputs::refresh_scanout_feedback(self);
             }
@@ draw_pass, pool renderer creation failed
                 self.gpu.note_offload_failure(Instant::now());
                 self.render_nodes.clear();
+                self.surface_signature = 0;
+                crate::dmabuf::reset_drm_route_feedback();
@@ quiesce, after invalidating the pool and releasing render_nodes
             self.render_nodes.clear();
+            self.surface_signature = 0;
+            crate::dmabuf::reset_drm_route_feedback();
```

Before taking B, use the all-output refresh hunk in C: after a reset it must recache **all** live local hints, not just the first. In `drm/init.rs` schedule repaint for an affected secondary event rather than doing KMS work in that callback. This is a transition fence, not a new retry timer: if a rebuild is still in backoff, the next allowed paint retries it.

```diff
@@ drm/init.rs, udev source
-    handle.insert_source(udev_backend, move |event, (), _state| {
+    handle.insert_source(udev_backend, move |event, (), state| {
@@ drm/init.rs, secondary pool invalidation
                 d.gpu.invalidate();
                 d.render_nodes.clear();
+                d.surface_signature = 0;
+                crate::dmabuf::reset_drm_route_feedback();
+                state.request_full_redraw();
@@ dmabuf.rs, after clear_feedback_snapshot
 }
+
+#[cfg(feature = "multi-gpu")]
+pub(crate) fn reset_drm_route_feedback() {
+    invalidate_cache();
+    with_feedback_state_mut(|state| {
+        state.snapshot = state.default_snapshot.clone();
+        state.reset_scanout();
+    });
+}
```

## C. Companion: refresh live tables without selecting an output

In `drm/outputs.rs:856`, replace the entry's first-output extraction with a loop and keep the existing body in the new per-output function. That body can still return early for a missing mode or rung without losing sibling feedback.

```diff
@@ drm/outputs.rs
 pub(super) fn refresh_scanout_feedback(d: &Drm) {
-    let Some(out) = d.surfaces.first() else {
-        return;
-    };
+    for out in &d.surfaces {
+        refresh_output_scanout_feedback(d, out);
+    }
+}
+
+fn refresh_output_scanout_feedback(d: &Drm, out: &OutputSurface) {
     let Some(rung) = out.scanout_rung else {
@@ drm/outputs.rs, at end of refresh_output_scanout_feedback
-    install_offload_feedback(d, out, identity);
+    install_offload_feedback(d, out, identity, rung);
@@ drm/outputs.rs, apply the local modifier policy to the offload plane table too
-fn install_offload_feedback(d: &Drm, out: &OutputSurface, identity: ScanoutOutput) {
+fn install_offload_feedback(
+    d: &Drm,
+    out: &OutputSurface,
+    identity: ScanoutOutput,
+    rung: ScanoutRung,
+) {
@@ drm/outputs.rs, in install_offload_feedback's plane table
         .formats
         .iter()
         .copied()
+        .filter(|format| rung.allows(format.modifier))
         .collect();
@@ dmabuf.rs, FeedbackState::cache_scanout
-        if self.primary_output != Some(output) {
-            self.clear_hint();
-            self.holds.remove(&output);
-            self.clear_stale_holds(output);
-        }
-        self.primary_output = Some(output);
         self.pending_scanouts.insert(output, feedback);
         self.install_pending(output)
```

The cache hunk makes registration neutral; frame observations still drive the existing one-output hold. When B resets on topology or pool changes, no old hold can reinstall an obsolete row. Existing same-output and switch hold tests should be run alongside a new test that caching B while A is held leaves A's snapshot active. This does **not** implement per-surface steering. For that follow-up, key the cache by `(KMS card, connector, surface generation)` plus mode/transform, resolve the actual output for each surface before selecting its snapshot, and republish default on removal even for clients not committing. Feed hold sampling only after a successful KMS queue (or retire it on the matching generation's vblank if the signal is meant to mean *presented*): `render_and_record!` in `drm/mod.rs` currently samples before the fence gate and queue.

## D. Integration gate: wire a real `DmaBufCopy` signal, not a guessed error

Do not apply this hunk independently. First, the planner must receive real connectors and live card IDs, and `Drm` must retain the matching `RenderDecision` as `render_decision: Option<device::RenderDecision>`. Rebuild that decision from the **installed** pair on topology change, resume, or pool replacement. Second, expose a typed `DirectFrameCopy` error from the existing renderer owner, with an `is_direct_frame_copy_failure(&error)` classifier for the concrete compositor error, re-exported by `render::multi_gpu`. The typed source is the target import of the *already negotiated direct* frame buffer at `third_party/smithay/src/backend/renderer/multigpu/mod.rs:1162–1174`. Do not tag client import, generic `Target`, atomic-test, fence, or queue failures. Initial negotiation falling back to its internal CPU copy is not an error; expose an explicit transfer outcome separately if it should be counted.

Once those prerequisites exist, take these `drm/mod.rs` anchors on top of A. On a tagged failure the current frame takes local Glow. The planner's `CpuUpload` is a requested policy, not evidence of a CPU transfer; until the pool exposes a forced-CPU selector, the hunk treats it as local fallback for that output only.

```diff
@@ draw_pass, before defining render_and_record
+            #[cfg(feature = "multi-gpu")]
+            let mut offload_copy_failed = false;
             macro_rules! render_and_record {
-                ($renderer:expr, $elements:expr) => {{
+                ($renderer:expr, $elements:expr, $on_error:expr) => {{
@@ the non-atomic render error, before out.frames.fail()
+                            ($on_error)(&error);
                             out.frames.fail();
@@ draw_pass, before asking for an offload renderer
+            #[cfg(feature = "multi-gpu")]
+            let connector = u64::from(u32::from(out.connector));
             #[cfg(feature = "multi-gpu")]
             if let Some((render, output)) = self.gpu.offload_pair(self.primary_dev)
                 && !state.session_locked
+                && self.render_decision.as_ref().is_some_and(|decision| {
+                    decision.plan.render == render
+                        && decision.plan.routes.iter().any(|route| {
+                            route.connector == connector
+                                && route.card == output
+                                && route.copy == gpu_select::CopyPath::DmaBuf
+                        })
+                })
@@ inside the offload branch, after let queued_before
-                            offload_painted = render_and_record!(&mut renderer, &offload);
+                            offload_painted = render_and_record!(&mut renderer, &offload, |error| {
+                                offload_copy_failed =
+                                    render::multi_gpu::is_direct_frame_copy_failure(error);
+                            });
@@ after the pool renderer borrow, before the local fallback
+            #[cfg(feature = "multi-gpu")]
+            if offload_copy_failed && let Some(decision) = self.render_decision.as_mut() {
+                device::recover_render(decision, gpu_select::Failure::DmaBufCopy { connector });
+            }
             if !offload_painted {
-                render_and_record!(&mut self.renderer, elements);
+                render_and_record!(&mut self.renderer, elements, |_| {});
             }
```

For two live KMS cards, change `OutputFacts`, `OutputRoute`, and `Failure::DmaBufCopy` to use a composite connector key before landing this hook: connector handles are local to a DRM device. A second card also needs its own opened device, GBM allocator, notifier, CRTC namespace and teardown, not only a new route. An FD/source is owned by its card; tear down that card's outstanding frames and hints without touching other cards. Retain current primary-loss behavior until an explicit surviving-card policy owns re-election. For transfers and offload feedback, retain per-node import and export pairs and per-output plane/rung pairs; resolve sibling node paths to card keys at selection, and render-node IDs for feedback. Neither a GLES capability bit nor an arbitrary first-output format is a substitute for those tables.

## Integrator checks (not run by this worker)

- Build DRM with and without `multi-gpu`. Exercise offload render error, queue rejection, watched fence, and atomic-test reset: only an unsuccessful non-atomic render attempts same-pass Glow; no double queue.
- Two connectors on one KMS card with differing modifier support: verify each output's feedback, no hint for a filtered modifier, and no snapshot switch merely from registering or refreshing a sibling.
- Remove and re-add the offload card with a static scene; verify repaint without client input, cache misses on the rebuilt pool, and no stale offload hint. Unplug all outputs and verify pending imports finish; replug at identical geometry and verify new state.
- Inject a direct transfer rejection on one connector while its sibling keeps offloading. Distinguish confirmed direct transfer, internal CPU transfer, and local Glow in evidence; verify no false downgrade on client import, fence deferral, or atomic rejection.
- With outputs physically wired to separate cards, record connector/CRTC, KMS device, render node, allocation device, and feedback. The present architecture cannot pass simultaneous scanout on both cards; this test gates the broader owner change, not hunks A–C.
