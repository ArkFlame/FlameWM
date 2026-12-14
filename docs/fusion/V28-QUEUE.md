# V28 ready queue (disjoint briefs; parent grants exact paths at launch)

All source-only, UNBUILT/UNTESTED. One writer per path. Reuse the V27 cohort first; these are the next 20+ candidates for freed slots.

1. A01 desktop-frame property consumers: content damage still wakes consumers after identity-only publish (present.rs/backdrop desktop/live_backdrop).
2. A02 game output vs side-by-side scene: per-commit CPU work, output-local scene revisions, static tile reuse (Wayland render/drm).
3. A03 prepared frame retained through fence/EBUSY; callbacks tied to submitted+presented generation (Wayland).
4. A04 direct scanout eligibility by actual cover/opaque/transform/plane support; mixed outputs, gamma fallback (Wayland).
5. A05 hover old/new damage and actual upload bytes; no full-panel repaint from unchanged semantic hover (render-x11/render-core).
6. B01 canonical measured geometry -> hit/popup bounds; retire duplicated constants only with real shared owner.
7. B02 virtual list node count proportional to viewport + overscan; stable identity across resize/filter (TM/app picker/Explorer).
8. B03 projection cache ownership by document/surface identity + generation; CalendarState invalidation matrix.
9. B04 popup lifecycle transaction: map/show/paint/grab/open/timers; shared recovery gaps beyond Q08/Q09.
10. B05 shared native components: icon-button/row/tabs/slider/dialog tokens and accessibility.
11. C01 aggregate raster residency: owners of Arc slices/copies, byte-aware eviction, release on destroy.
12. C02 GPU import/texture lifetime vs dmabuf epoch + pool generation; in-flight release and fences.
13. C03 X11 backbuffer ownership across initial map/resize/expose; other full-copy sites.
14. C04 ImageViewer large images: lazy scaled decode, byte-limited history, stale cancel.
15. C05 screenshot/capture real producer/consumer buffers (not the PipeWire codec crate).
16. D01 shell tick deadlines: one next-earliest deadline, no duplicate timer, DST/midnight/resume preserved.
17. D02 push_result failed wake write: EAGAIN vs closed vs consumer disconnect; terminal completion proof.
18. D03 session startup/stop/restart dependency DAG and cleanup; no live logind tests.
19. D04 shared D-Bus subscription/owner generations across NM/BlueZ/audio/power/notifications.
20. D05 GameMode bounded candidate sampling, protected scopes, restore/readback; quotas stay off.
21. E01 Explorer large folder: visible-first metadata/sort/thumbnail, stable identity, bounded results.
22. E02 Explorer marquee: exact changed membership + old/new outline damage; no all-file scan per motion.
23. E03 remote-fs transfers: streaming backpressure/cancel, chunk ownership, async probes.
24. E04 Terminal PTY burst ownership and dirty-row presentation; hidden tab correctness.
25. E05 Task Manager sampler lifecycle while hidden; stable PID+start selection; fixed columns.
26. E06 Finder shared catalog revisions, stale query cancel, bounded preview.
27. E07 Settings compact categories and reusable percent sliders; latest-value coalescing + final ack.
28. E08 Connections/mixer end-to-end radio/pairing/routing with actionable errors.
29. E09 native X11 WM property batching and stable generation on map/configure/unmap/focus.
30. E10 app startup shared catalog/watch invalidation, at-most-once launch, real Exec/DBus activation.
31. F01 bounded error/notification/outcome retention by actual queue owner (not a Q05/Q06 rerun).
32. F02 IPC snapshot serialization: avoid whole-snapshot clones when one field changes; keep wire compatibility.
33. F03 shutdown/async worker cancellation: no detached blocked threads per reopen.
34. F04 theme/font/icon generation: one canonical generation, no same-theme recalc, scale/accessibility preserved.
35. F05 accessibility/focus consistency across modal dialogs and lists; no duplicate key action.
