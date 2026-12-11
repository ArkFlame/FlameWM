# V20 Wayland snapshot trace — incomplete

This is source research, not an implementation or runtime proof. The trace is
not complete enough to implement the requested snapshot safely. In particular,
the native Wayland client credential API and its error semantics have not been
verified from the pinned `wayland-server` source, and the renderer visibility
cache has not been proven current at the proposed boundary. Do not treat
unknown facts as negative facts or use an untrusted PID for policy.

## Candidate batch boundary

`crates/flamewm-wm-wayland/src/main.rs:740-753`, the callback passed to
`event_loop.run` in `run`, is a candidate: it runs after dispatch, and its
`service.after_dispatch(state)` can itself change state. The snapshot call
would have to follow that call, not precede it. This is not yet a proven
boundary for every backend, deferred state transition, or renderer cache.
Loop failure bypasses the callback (`main.rs:755-757`); teardown and worker
invalidation therefore need their own explicit handling.

Illustrative placement only, not an apply-ready patch (the method and its
state, generation and worker do not yet exist):

```diff
         if let Some(service) = state.control.clone() {
             service.after_dispatch(state);
         }
+        state.emit_resource_snapshot_after_dispatch();
     });
```

No exact bounded latest-wins sender hunk is supplied: worker ownership,
notification, shutdown, replacement and race handling remain untraced. A
bounded channel that merely drops a new snapshot when full is not latest-wins.
Generation must identify the session and advance monotonically, and stale
work must not be applied after session replacement or teardown.

## Evidence collected

* The proposed contract is `WindowResourceSnapshot` in
  `docs/fusion/V20-design-policy.md:193-202`: session, generation, enabled,
  seat activity, lock, optional output inventory, and apps. An app has unit,
  safety, exclusions and windows; a window has mapped, visible, focused, kind
  and bounds (`:160-191`). Workspace and occlusion feed these fields rather
  than appearing as independent snapshot fields.
* `model.rs:159-193` records client rectangle, workspace, minimized, mode,
  fullscreen lifecycle and owner. `WindowModel::visible_top_first_iter`
  (`model.rs:712-718`) filters current workspace and minimized state, not
  occlusion. `switch_workspace` and `minimize` update model state and its
  revision (`model.rs:901-917`); restore follows.
* Native Wayland `CompositorHandler::commit` is at `handlers.rs:339`;
  `new_toplevel` is at `:942`, fullscreen requests at `:1160` and `:1172`,
  and toplevel destruction at `:1200`. These are starting points, not a
  completed map/unmap/commit or focus trace.
* XWayland map handling is at `xwayland.rs:2340` and `:2369`; unmap and
  destruction both call `forget_x11` at `:2403-2408`. Fullscreen handlers are
  at `:2533` and `:2537`. Override-redirect surfaces and managed windows
  follow different map paths.
* `State::session_locked` is declared at `state/mod.rs:640`; lock and unlock
  paths are `session_lock.rs:154-210`. DRM logind pause, resume and activation
  are handled in `drm/events.rs:323-400`; input-device pause is distinct from
  primary DRM pause. `drm/outputs.rs:352-355` gates power commits on pause
  and `drm.session.is_active()`. How to expose an authoritative seat fact
  across all backends without a syscall remains unresolved.
* The renderer owns an `OcclusionCache` in `render/mod.rs:2628-2680`; it
  recomputes from an ordered stack when the key changes and keeps covered
  window IDs. Its freshness and accessibility outside paint must be established
  before using it. Recomputing occlusion in the emitter is prohibited.
* `Cargo.lock:2804-2805` pins Smithay 0.7.0 and `Cargo.toml:156` patches it
  to `third_party/smithay`. Smithay's X11 surface
  `get_client_pid` (`third_party/smithay/src/xwayland/xwm/surface.rs:956`)
  issues an XRes `LOCAL_CLIENT_PID` query. That query is not suitable inside
  the no-syscall snapshot boundary. The XWayland server's Wayland credentials
  identify the server, not an individual X11 client; `_NET_WM_PID` is not
  sufficient as trusted identity. A separately verified cached identity is
  required, or identity must remain unknown.

## Outstanding work

Trace the complete focus, native mapping and commit lifecycle, output inventory,
power and hotplug, workspace, lock, and VT state paths, including the backend
and `after_dispatch` call graph. Establish geometry and existing visibility
freshness, trusted native credentials and XWayland cache provenance; map every
contract field conservatively. Then provide exact before/after hunks for the
emitter and bounded latest-wins sender, plus X11/Wayland parity notes. No
build, test, runtime, installation, or version-control command was run.
