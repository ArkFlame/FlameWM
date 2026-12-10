# FlameWM engineering ledger

Canonical, compact index of mechanisms and their evidence state. Current source and
executed evidence outrank documentation, plans and reference material: a symbol in the
tree is **not** runtime proof. This ledger is the **denylist against redundant work** —
check your mechanism here before scouting or patching. Reopen a row only with concrete
new evidence (fresh build, test, capture or hardware run), never a restated plan. Every
landed slice updates its row (state, commit, evidence link) in the same change.

Do not duplicate the matrices: canonical statuses/dimensions live in
`docs/perf-loop/FEATURE-MATRIX.md` and `docs/perf-loop/LIVE-MATRIX.md`; sessions and
ownership in `docs/perf-loop/CPU-CAMPAIGN-REGISTRY.md`; raw runs in
`docs/perf-loop/evidence/`. This ledger only routes to them.

Verification scale (HEAD `19e3b635f`, 0.2.34 wave): default **7553** tests, DRM+multi-GPU
(feature-enabled) **7645** tests, 182 suites (`CHANGELOG.md` 0.2.34). Tag note: `v0.2.34` =
`50f46ee21` has Cargo.toml/CHANGELOG at 0.2.33 but Cargo.lock at 0.2.34; repaired by
`ecb6a661f` (tag untouched). Deb sha256 `e3d2a74113076fb2c0451f596a212c1ac16e7d0cfce15449870527a2c266717b`
is identical on Kingston; staged bins are byte-identical to the deb. Commits after the tag
(`ecb6a661f`, `3dc4bef13`, `19e3b635f`) are not in that deb. Earlier landed gates: 0.2.33
R1–R8 slice (`34ea1b48f`, lockfile `c39455cc`) 7549 / 7640, seven non-Cargo gates clean;
0.2.32 7518 / 7607 (`CHANGELOG.md`); targeted `assistant+lock+applications` 314/314
(`LIVE-MATRIX.md`). All are test evidence only; none is hardware proof.

States: `CLOSED` verified in the stated scope · `WIRED` compiled, live proof pending ·
`OPEN` scouting, no landed fix · `BLOCKED` exact blocker + unblock condition ·
`REJECTED` evidence recorded · `USER-OWNED` manual/hardware step required.

## A. Campaign closed — allocation, queue, lock, control

| ID | Component / mechanism | Owner (typed) | Source symbol | Commit | Upstream ref | Verification scope | State | Evidence |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| ALLOC-01 | In-place damage band coalescing | render-core | `coalesce_bands`, `coalesced_bound` | 0.2.26 `ac5ce3563` | — | unit + gate; coverage equivalence unchanged | CLOSED | LIVE-MATRIX.md |
| ALLOC-02 | Scene visitor feed (no per-frame `Vec<SceneItem>`) | wm-wayland/drm | `fullscreen_top_on`, scene visitor call site | 0.2.18 `acdf3c068` | — | unit + gate; equivalence test vs Vec fold | CLOSED | CHANGELOG 0.2.18 |
| ALLOC-03 | Application catalog Arc cache | flamewm-applications | `SharedApplicationCatalog`, cached resolve | 0.2.21 `5759a47c2` | — | unit + gate | CLOSED | FEATURE-MATRIX SCAN-05 |
| ALLOC-04 | Pooled thread-local scratch (occluders, popups, text) | wm-wayland / render-core | pooled buffer helpers | 0.2.23 `bf79374c5` | — | unit + gate | CLOSED | CHANGELOG 0.2.23 |
| QUEUE-01 | Bounded DMABUF / screencopy / child registrations | wm-wayland / reactor | bounded queue guards | 0.2.27 `37f657021` | — | unit + gate; read-only double/never-fail review | CLOSED | CHANGELOG 0.2.27 |
| QUEUE-02 | Popup tracking cap per surface | wm-wayland/handlers | popup tracking cap (64) | 0.2.29 `b04c49054` | — | unit + gate | CLOSED | CHANGELOG 0.2.29 |
| LOCK-01 | Lock render buffers / ribbons / wallpaper clone | wm-x11 / wm-wayland | lock cover render path | 0.2.31 `bc808e284` | — | 314/314 targeted + gates | CLOSED | LIVE-MATRIX.md |
| LOCK-02 | Lock event-driven input / tick | wm-x11 / wm-wayland | lock input/tick path | 0.2.31 `bc808e284` | — | 314/314 targeted + gates | CLOSED | LIVE-MATRIX.md |
| LOCK-03 | Screencopy TOCTOU + one-shot failure | wm-wayland/screencopy | `lock()` drain, `Copy` recheck | 0.2.28 `239a0d038` | — | unit + gate | CLOSED | CHANGELOG 0.2.28 |
| LOCK-04 | Keyboard grabs cleared on lock | wm-wayland/control | move/resize grab clear | 0.2.29 `b04c49054` | — | unit + gate | CLOSED | CHANGELOG 0.2.29 |
| CTRL-01 | Deferred shortcut commits until save succeeds | reactor/control | shortcut commit path | 0.2.30 `0daf152e2` | — | unit + gate | CLOSED | CHANGELOG 0.2.30 |
| CTRL-02 | D-Bus published/seen cache rollback on send failure | reactor/dbus | cache rollback path | 0.2.30 `0daf152e2` | — | unit + gate | CLOSED | CONTROL-RELIABILITY-0.2.29.md |
| CTRL-03 | Derived-only settings freshness | shell / wm-wayland | derived-change refresh guard | 0.2.29 `b04c49054` | — | unit + gate | CLOSED | CHANGELOG 0.2.29 |
| CTRL-04 | Failed spawn kills and reaps child | reactor/control | lock-supervisor spawn guard | 0.2.30 `0daf152e2` | — | unit + gate | CLOSED | CHANGELOG 0.2.30 |
| STALE-REPAINT | Exposure restore requires valid region base | render-x11 | exposure restore guard | 0.2.25 `60a8d1e1e` | — | unit + gate | CLOSED | LIVE-MATRIX.md |

## A2. R1–R8 slice — landed in 0.2.33, gate clean

The R1–R8 slice landed in 0.2.33 (`34ea1b48f`, lockfile `c39455cc`): default **7549** /
feature-enabled **7640** tests, both cargo checks clean and seven non-Cargo gates clean.
This is test evidence only; no row here is runtime or hardware proof.

| ID | Component / mechanism | Owner (typed) | Source symbol | Commit | Upstream ref | Verification scope | State | Evidence |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| R1-BRIGHT | Async brightness writes | shell / dbus | nonblocking `BusPump::send`, per-write seq, absolute deadline, rapid-key accumulation | 0.2.33 `34ea1b48f` | R1 | default 7549 / feature 7640, both checks clean | CLOSED | CHANGELOG.md 0.2.33 |
| R6-DBUS-SYNC | Shell synchronous D-Bus removal | shell / dbus | quick-control open, weather, stale-recovery call sites | 0.2.33 `34ea1b48f` | R6 | default 7549 / feature 7640, both checks clean | CLOSED | CHANGELOG.md 0.2.33 |
| LOCK-PDEATHSIG | Orphaned-lock child termination | wm-x11 / reactor | `PDEATHSIG` on lock child | 0.2.33 `34ea1b48f` | — | gate clean | CLOSED | CHANGELOG.md 0.2.33 |
| PORTAL-ADV | Portal ScreenCast advertisement removal and desktop identity | shell / portal | ScreenCast advertisement removal, `XDG_CURRENT_DESKTOP` correction | 0.2.33 `34ea1b48f` | — | 8/8 routing checks + gate; real backends stay open | CLOSED | CHANGELOG.md 0.2.33 |
| KDE-IDENTITY | Empty `KDE_*` identity removal | shell / dbus | `KDE_*` identity fields | 0.2.33 `34ea1b48f` | — | gate clean | CLOSED | CHANGELOG.md 0.2.33 |
| POLKIT-REAP | Polkit child reaping | reactor / polkit | polkit child watch and reap | 0.2.33 `34ea1b48f` | — | gate clean | CLOSED | CHANGELOG.md 0.2.33 |
| PROF-RINGS | Profiler p99 / phase-latency rings and report labels | flamewm-profiler | p99 ring, phase-latency ring, report labels | 0.2.33 `34ea1b48f` | — | gate clean; recording only, no measurement claim | CLOSED | CHANGELOG.md 0.2.33 |
| PHASE-PROBES | Phase probes | flamewm-profiler / wm-wayland | `input_dispatch`, `dispatch_scene`, `scene_flip` | 0.2.33 `34ea1b48f` | — | gate clean; no physical photon proof | CLOSED | CHANGELOG.md 0.2.33 |
| LAT-HARNESS | Matched-latency harness | perf harness | matched-latency script under `scripts/perf` | 0.2.33 `34ea1b48f` | — | harness exists and is gated; measurement not executed | CLOSED | CHANGELOG.md 0.2.33 |
| XINJECT-TS | Inject timestamps | perf harness | `xinject` inject timestamps | 0.2.33 `34ea1b48f` | — | gate clean | CLOSED | CHANGELOG.md 0.2.33 |

## B. Wired / compiled, live or hardware proof pending

Never read these rows as hardware proof.

| ID | Component / mechanism | Owner (typed) | Source symbol | Commit | Upstream ref | Verification scope | State | Evidence |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| JAY-03 | Direct scanout eligibility precheck | wm-wayland/drm | per-output gate + counters, `install_scanout_feedback` | 0.2.25 `60a8d1e1e` | JAY / .vendor/jay | compile + unit; capability only | BLOCKED — no safe console takeover; unblock with explicitly safe DRM master + VT switch proof | DRM-PREFLIGHT-0.2.24.md |
| JAY-04 | Multi-GPU offload | wm-wayland/drm | `render::multi_gpu::refresh`, `offload_elements` | 0.2.25 `60a8d1e1e` | JAY | compile + unit; fields wired | BLOCKED — no multi-GPU presentation run; unblock with hardware offload capture | DRM-PREFLIGHT-0.2.24.md |
| JAY-05 | DMA-BUF lifecycle / scanout feedback | wm-wayland/dmabuf | `refresh_scanout_feedback`, `set_surface_feedback` | 0.2.25 `60a8d1e1e` | JAY | compile + unit | WIRED | LIVE-MATRIX.md |
| JAY-06 | Explicit sync / syncobj advertisement | wm-wayland/drm | `ensure_drm_syncobj`, EGLFence pacing | 0.2.25 `60a8d1e1e` | JAY | compile + unit; implicit EGLFence authoritative | WIRED | LIVE-MATRIX.md |
| JAY-07 | Hardware cursor / colour scoping | wm-wayland/drm | cursor-only dirty scope | 0.2.25 `60a8d1e1e` | JAY | compile + unit; no hardware cursor readback | BLOCKED — no hardware cursor proof; unblock with DRM cursor capture | DRM-PREFLIGHT-0.2.24.md |
| GAMESCOPE-03 | Overlay planes / scanout flags | wm-wayland/drm | plane counters, `frame_flags` | 0.2.25 `60a8d1e1e` | GAMESCOPE | compile + unit; atomic TEST_ONLY only | BLOCKED — no atomic hardware proof; unblock with plane assignment run | DISCOVERY-WAVE-0.2.24.md |
| GAMESCOPE-05 | VRR | wm-wayland/drm | `VrrSupport`, `vrr_decision`, `vrr_supported`, `use_vrr` | 0.2.25 `60a8d1e1e` | GAMESCOPE | compile + unit; probe shows capability only | BLOCKED — no VRR monitor and console takeover unsafe; unblock with VRR-capable display + safe console | DRM-PREFLIGHT-0.2.24.md |
| GAMESCOPE-07 | Fullscreen fast path | wm-wayland/drm | fullscreen eligibility / restored composition | 0.2.25 `60a8d1e1e` | GAMESCOPE | compile + unit | BLOCKED — no hardware proof; unblock with atomic fullscreen run | LIVE-MATRIX.md |
| COSMIC-01 | Fullscreen drops overlay-plane scanout bit | wm-wayland/drm | `frame_flags` (drops `ALLOW_OVERLAY_PLANE_SCANOUT`) | 0.2.25 `60a8d1e1e` | `.vendor/cosmic-epoch/.../kms/surface/mod.rs` (GPL-3.0) | pure unit `fullscreen_scanout_drops_the_overlay_plane_fallback` | BLOCKED — hardware presentation unverified; unblock with fullscreen capture | DISCOVERY-WAVE-0.2.24.md |
| SWAY-02 | Adaptive render budget | wm-wayland/state | `BuildBudget::admit`, `BuildBudget::record` | 0.2.20 `de012d523` | SWAY | compile + unit; no measured gain claimed | WIRED | LIVE-MATRIX.md |
| SWAY-03 | Bounded geometry configure transaction | wm-wayland/state | `GEOMETRY_ACK_TIMEOUT`, 150 ms expiry | 0.2.20 `de012d523` | SWAY | compile + unit | WIRED | LIVE-MATRIX.md |
| 8.4 | Desktop frame publication | wm-wayland / desktop | serial-suppression call site | 0.2.25 `60a8d1e1e` | — | compile + unit; no live serial consumer | WIRED | LIVE-MATRIX.md |
| SATELLITE-04 | Rootless XWayland lifecycle | wm-wayland/xwm | `note_lifecycle`, `lifecycle_transition` | 0.2.20 `de012d523` | SATELLITE | compile + unit | WIRED | LIVE-MATRIX.md |
| 8.2 | Selection-rectangle fast path | desktop / render-x11 | marquee + batched X11 strips | 0.2.25 `60a8d1e1e` | LABWC | compile + unit; benchmark attempted, no gain | WIRED | matched-0.2.18-0.2.24-verdict.md |

## C. Rejected / deferred with evidence — do not reland without the stated trigger

| ID | Component / mechanism | Owner (typed) | Source symbol | Commit | Upstream ref | Verification scope | State | Evidence |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| JAY-01 | Vulkan backend | docs (read-only scout) | `backend_vulkan` is instance/allocator only | 0.2.24 `d165a7b8c` | .vendor/jay | pinned Smithay has no Vulkan renderer; ash absent; unsafe denied | REJECTED | FEATURE-MATRIX.md JAY-01 |
| KWIN-01 | Opaque-covered damage culling | docs (read-only scout) | `render_elements!` / `Elem::damage_since` | 0.2.25 `60a8d1e1e` | `.vendor/kwin` | no macro hook; `DamageSet` immutable; second `impl Element` illegal | REJECTED — reopen only with a macro hook or justified renderer refactor | DISCOVERY-WAVE-0.2.24.md |
| GAMESCOPE-06 | Scaling / filtering | docs (read-only scout) | GlowRenderer swapchain | 0.2.24 `d165a7b8c` | GAMESCOPE | one-pass scaling already present; GlowRenderer owns swapchain | REJECTED | FEATURE-MATRIX.md GAMESCOPE-06 |
| REV-FENCE | Revision-fence-only settings freshness | reactor / shell | derived-change refresh guard | 0.2.29 `b04c49054` | — | derived-only changes must refresh despite unchanged revision; stale snapshots still rejected | REJECTED | CONTROL-RELIABILITY-0.2.29.md |
| DBUS-ACK | D-Bus method-return as completion ack | reactor/dbus | `polkit_agent` reply path | 0.2.29 `b04c49054` | — | method_return is sent before outcome; ack semantics must wait for cancel/result | REJECTED | docs/backlog/remaining-audit.md |
| LOCK-05-AUTH | X root property as lock authority | wm-x11 / docs | `_FLAMEWM_SESSION_LOCKED` | 0.2.32 `1a2aafd8f` | — | defense-in-depth only; any display-access client can spoof the property | REJECTED as authority | CHANGELOG 0.2.32 |
| DEFER-DPMS | DPMS-off gating | wm-wayland/drm | DPMS gate | 0.2.25 `60a8d1e1e` | — | deferred, not implemented; no wlr-output-power or ext-idle-notify protocol support | OPEN | LIVE-MATRIX.md §Fresh evidence; scout verdict |
| DEFER-FRAME-TIME | Recursive frame-time estimation | wm-wayland/frame pacing | frame-time journal | 0.2.25 `60a8d1e1e` | KWIN | deferred, not implemented | OPEN | DISCOVERY-WAVE-0.2.24.md |
| DEFER-VRR-CURSOR | VRR cursor handling | wm-wayland/drm | cursor cadence | 0.2.25 `60a8d1e1e` | GAMESCOPE | deferred, not implemented | OPEN | LIVE-MATRIX.md |
| DEFER-PRESENT-GRID | Gamescope present-target re-anchoring | wm-wayland/frame pacing | present target | 0.2.25 `60a8d1e1e` | GAMESCOPE | deferred, not implemented | OPEN | LIVE-MATRIX.md |
| DEFER-MULTI-SURFACE-TXN | Atomic multi-surface transaction | wm-wayland/state | per-surface configure transaction | 0.2.20 `de012d523` | SWAY | only bounded single-surface transaction landed | OPEN | FEATURE-MATRIX SWAY-03 |
| BROWSER-GATE | Nested-browser runtime smoke | docs (read-only scout) | nested Chromium harness | 0.2.25 `60a8d1e1e` | — | snap network plug + static `about:blank` cannot prove web content | BLOCKED — no usable nested browser; unblock with a network-capable nested browser run | BROWSER-GATE-FEASIBILITY.md |
| NOPROFILE | `noprofile-normalized` benchmark verdict | docs (read-only scout) | marquee harness | 0.2.25 `60a8d1e1e` | — | 4.4× varying bracket denominator; early-ending bracket from SIGCHLD-interrupted wait | REJECTED — both defects fixed; superseded by matched ABBA verdict | matched-validity-and-absolute.md |

## D. Responsiveness / recovery frontier — landed code above, proof still open

Section A2 closes the landed R1–R8 code, including DRM recovery steps, stroke XOR damage
and the portal advertisement removal. Rows here stay non-closed until fresh runtime or
physical evidence exists: a harness, phase probe or fault-tolerant path is not an executed
measurement. States remain the six defined above.

| ID | Component / mechanism | Owner (typed) | Source symbol | Commit | Upstream ref | Verification scope | State | Evidence |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| RESP-01 | Physical input-to-photon latency | docs (scout) / unassigned | `input_dispatch` → `dispatch_scene` → `scene_flip` probes | 0.2.33 `34ea1b48f` | KDE / cosmic precedent, read-only | probes + matched-latency harness landed; physical measurement not executed | USER-OWNED — needs physical display and input-to-photon capture | docs/BACKLOG.md, PHASE-PROBES row |
| RESP-02 | Stroke / drawing damage scoping | render-x11 / render-core | XOR stroke-coverage damage + independent analytic oracle | 0.2.33 `34ea1b48f` | — | unit with independent oracle + gate | CLOSED | CHANGELOG.md 0.2.33 |
| REC-01 | DRM recovery steps 1–4 | wm-wayland/drm | vblank/`frame_submitted` gating + generation; generation-tagged removable timers; device-loss epoch quiescence; per-output retry escalation + `last_good_mode` rollback | 0.2.33 `34ea1b48f`; rescan-B fix 0.2.34 `bca50f9a4` (in tag) | — | compile + unit + gate; rescan-B second error (one epoch permanently quiescing the backend) fixed in code: error epochs reset per device loss; real fault/vblank proof USER-OWNED | WIRED | CHANGELOG.md 0.2.33, 0.2.34 |
| REC-01-PROOF | Real DRM/KMS vblank and fault proof | docs (scout) / unassigned | DRM vblank and device-loss paths | — | — | no fault-injection or KMS vblank run | BLOCKED — console takeover unsafe; unblock with safe console + real vblank/fault capture | DRM-PREFLIGHT-0.2.24.md, docs/SESSION-RECOVERY.md |
| REC-02 | Session / systemd integration | docs (scout) / unassigned | logind session path | — | — | handoff topic; live logind not exercised | OPEN | docs/BACKLOG.md, docs/SESSION-LOGOUT.md |
| REC-03 | Portal ScreenCast advertisement removal | shell / portal | ScreenCast advertisement, `XDG_CURRENT_DESKTOP` routing | 0.2.33 `34ea1b48f` | — | 8/8 routing checks + gate; real backend not exercised | CLOSED | CHANGELOG.md 0.2.33 |
| REC-03-REAL | Real portal backends / PipeWire | docs (scout) / unassigned | portal ScreenCast stream owner | — | `.vendor/cosmic-epoch` (idea only) | no real backend or PipeWire stream proof; ScreenCast has no provider, route xdg-desktop-portal-wlr untested | BLOCKED — no real portal backend in the harness; unblock with a real portal + PipeWire capture run | docs/perf-loop/evidence/BROWSER-GATE-FEASIBILITY.md |
| REC-04 | Service freshness (launcher / catalog) | docs (scout) / unassigned | catalog refresh path | — | — | handoff topic; unit only where landed | OPEN | docs/BACKLOG.md, docs/backlog/remaining-audit.md |
| RESP-03 | PSS attribution gap (~40 MB heap/anon) | docs (scout) / unassigned | unattributed `[heap]`/`[anon]` | — | — | handoff topic; needs massif or allocation hook | OPEN | docs/PERF_HOTLIST.md row 15 |
| LAT-MEASURE | Matched latency and PSS measurement | perf harness / unassigned | matched-latency harness output | a1fae7c41 (harness fix, D4 row MATCHED-HARNESS-FIX) | — | root cause of compositor `motion_events_s=0` identified: wrong display for XTEST injection, motion counter only on DRM path (winit not counted), stale helper binary. Trials 0232, 0233, 0234 INVALID (no xtest_rc, dirty tree, no epoch fields); baseline lacks phase probes, so phase values are unavailable, not zero. A VALID pair cannot be produced against the staged 0.2.33/0.2.34 binaries: they lack the winit motion counter and the gate needs equal instrumentation on both arms. No valid measurement; runtime-proof UNVERIFIED | BLOCKED-HEAVY — requires rebuilding both arms from source with the probe patch. Commands: `scripts/perf/build-input-helper --force`; `scripts/perf/test-matched-latency.sh`; `scripts/perf/matched-latency --base <stage> --cand <stage> --pairs 1 --out <dir>`, then `--validate-only` on the same dir. Expected gate: motions 122-126, reversals=10, sweeps=5, xtest_rc=0, compositor_motions*10>=motions*9 | docs/perf-loop/evidence/matched-latency-0232-0233/, docs/perf-loop/evidence/matched-latency-0233-0234/, MATCHED-GATES row, NEG-05 |
| VIS-01 | Visual frame-sequence proof | docs (scout) / unassigned | visual capture harness | — | — | no frame-sequence capture yet | OPEN | docs/BACKLOG.md, docs/perf-loop/LOG.md |
| LIVE-GATES | Hardware cursor / multi-output / Firefox / Steam / logout | docs (scout) / unassigned | DRM cursor path, session paths | — | — | capability only; no live runs | BLOCKED — no safe console, Firefox/Steam absent, logout ends session; unblock with user-owned live session | DRM-PREFLIGHT-0.2.24.md, LIVE-MATRIX.md §Unverified scenarios |

## D2. 0.2.34 rescan-B repairs — landed in HEAD, unit proof only

Unit-test scope only. Rows marked "post-tag" are in HEAD but not in the `v0.2.34` tag or its deb.
Hardware DRM, polkit and live-session proof is USER-OWNED for every row here.

| ID | Component / mechanism | Owner (typed) | Source symbol | Commit | Upstream ref | Verification scope | State | Evidence |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| DRM-REARM | DRM stall token, `ActivateSession` re-arm, retry flag | wm-wayland/drm | stall token, `ActivateSession` re-arm, retry flag | 0.2.34 `3dc4bef13` (post-tag) | — | unit only; stale watchdog fires no longer clear a live token; no DRM fault run | WIRED | CHANGELOG.md 0.2.34; hardware USER-OWNED |
| POLKIT-BUS-REAP | Polkit bus-dismiss reap | reactor / polkit | bus cancel path | 0.2.34 `3dc4bef13` (post-tag) | — | unit only; cancel-after-submit reap was UI-path only before this commit | CLOSED | CHANGELOG.md 0.2.35-unreleased |
| DISPATCH-SCENE-LABEL | `dispatch_scene` phase label = action→scene-flag take | wm-wayland / profiler | `dispatch_scene` probe | 0.2.34 `3dc4bef13` (post-tag) | — | unit; label measures action→scene-flag take, NOT build time | WIRED | PHASE-PROBES row; MATCHED-GATES row |
| PHASE-BUILD-END | `dispatch_scene` build-end probe | wm-wayland / profiler | build-end probe | — | — | not landed; no build-time measurement exists | OPEN | DISPATCH-SCENE-LABEL row |
| MUT-RECONNECT | Mutation worker reconnect | reactor / dbus | mutation worker reconnect | 0.2.34 `3dc4bef13` (post-tag) | — | unit only; no live bus restart | WIRED | CHANGELOG.md 0.2.34 |
| MATCHED-GATES | Matched-latency validity gates: clock-domain independent, epoch containment, helper exit, per-arm phase, reasons | perf harness | `scripts/perf/matched-latency` validity gates | 0.2.34 `19e3b635f` (post-tag) | — | fixture tests only; no valid trial yet | CLOSED | LAT-MEASURE row; NEG-05 |

## D4. 0.2.35-unreleased slices — verified-code only, runtime UNVERIFIED unless stated

Each row records two facts separately: the code/unit/gate scope (verified-code) and the
live or hardware proof (runtime-proof). No row here has runtime-proof; every one is
`UNVERIFIED` until a fresh session, capture or hardware run exists. This writer did not run
cargo or git; commit hashes are as reported for this wave. `CLOSED` here means verified-code
in the stated scope only, never runtime.

| ID | Component / mechanism | Owner (typed) | Source symbol | Commit | Upstream ref | Verification scope | State | Evidence |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| LOCK-SINGLE-HOLDER | Lock single-holder | wm-wayland / smithay patch | smithay patch | 0.2.35 `70a66e43b` | — | verified-code: patch-level change; runtime-proof: UNVERIFIED | WIRED | CHANGELOG.md 0.2.35-unreleased |
| SHELL-CTRL-SIGNAL | Shell control signal source self-removal and backoff | shell / reactor | control signal source | 0.2.35 `14357ce42` | — | verified-code: self-removal and backoff; runtime-proof: UNVERIFIED | WIRED | CHANGELOG.md 0.2.35-unreleased |
| SHELL-CTRL-FD | `Box::leak` fd residual in control signal source | shell / reactor | `Box::leak` of signal-source fd | — | — | known residual, no fix landed | OPEN | CHANGELOG.md 0.2.35-unreleased |
| DRM-UNPLUG-TIMER | DRM unplug timer cancel and refresh-token generation check | wm-wayland/drm | unplug timer cancel, refresh token generation | 0.2.35 `e5feb828a` | — | verified-code: unit/gate scope; runtime-proof: hardware UNVERIFIED | WIRED | CHANGELOG.md 0.2.35-unreleased; hardware USER-OWNED |
| XWM-SELECTION-CLEAR | XWM stale selection clear and layer-surface popup rescale | wm-x11/xwm, wm-wayland/layer | stale selection clear, layer popup rescale | 0.2.35 `45d958c22` | — | verified-code: unit/gate scope; runtime-proof: UNVERIFIED | WIRED | CHANGELOG.md 0.2.35-unreleased |
| POPUP-GRAB | xdg popup grab | wm-wayland/handlers | xdg popup grab | 0.2.35 `020eda360` | — | verified-code: unit/gate scope; runtime-proof: UNVERIFIED | WIRED | CHANGELOG.md 0.2.35-unreleased |
| POPUP-GRAB-LOCK | Lock regression of popup grab, fixed: lock dismisses popup grab, clears clipboard history, cancels switcher, redacts titles and app ids on bus and foreign-toplevel while locked | shell / wm-wayland / lock | popup grab lock path, bus and foreign-toplevel redaction | 0.2.35 `471aca4bd` (fixes `020eda360`) | — | verified-code: unit/gate scope; runtime-proof: UNVERIFIED | WIRED | CHANGELOG.md 0.2.35-unreleased |
| PANEL-APPID-REDACT | Panel task app-id and pin redaction on bus while locked | shell / panels | panel task app-id and pin redaction | 0.2.35 `a1e859e19` | — | verified-code: unit/gate scope; runtime-proof: UNVERIFIED | WIRED | CHANGELOG.md 0.2.35-unreleased |
| LAYER-KBD-INTERACTIVITY | Layer-shell `keyboard_interactivity` (exclusive/on_demand), focus restore on destroy, never during lock | wm-wayland/layer | keyboard_interactivity handling, focus restore | 0.2.35 `17cf38c25` | — | verified-code: unit/gate scope; runtime-proof: UNVERIFIED | WIRED | CHANGELOG.md 0.2.35-unreleased |
| SESSION-BRIDGE-ORDER | Session bridge starts after DISPLAY export; bounded loginctl/systemctl probes | shell / session | session bridge start, bounded probes | 0.2.35 `899def69e` (predecessor `ecad18a7b`) | — | verified-code: unit/gate scope; runtime-proof: autostart UNVERIFIED | WIRED | CHANGELOG.md 0.2.35-unreleased |
| SESSION-READY-DIR | Private ready-marker dir instead of predictable `/tmp` path; dex and x11-utils become Recommends | shell / session, packaging | ready-marker dir | 0.2.35 `899def69e` | — | verified-code: unit/gate scope; packaging Recommends not installed-tested; runtime-proof: UNVERIFIED | WIRED | CHANGELOG.md 0.2.35-unreleased |
| PORTAL-SCREENSHOT-CONSENT | Portal Screenshot non-interactive refused without consent (behaviour change: non-interactive callers now fail) | shell / portal | Screenshot non-interactive path | not recorded for this wave | — | verified-code: refusal path; trade-off accepted; runtime-proof: UNVERIFIED | WIRED | CHANGELOG.md 0.2.35-unreleased; supersedes PORTAL-SHOT in D3 |
| FLAMEWM-LOCK-SLOTRING | flamewm-lock SlotRing release test was feature-gated and never ran by default; `wl_buffer` non-exhaustive event handled so `--all-features` test build compiles | flamewm-lock | SlotRing release test, `wl_buffer` event handler | 0.2.35 `7708bc5e9` | — | verified-code: test now runs by default and `--all-features` compiles; runtime-proof: N/A (unit) | CLOSED | CHANGELOG.md 0.2.35-unreleased |
| IDLE-INHIBIT | Idle-inhibit liveness | shell / wm-wayland | idle-inhibit liveness | — | — | no landed fix; no runtime evidence. Scan G: idle-inhibit has a consumer gap, and there is no ext-idle-notify and no logind IdleHint, so the session cannot see inhibition | OPEN | CHANGELOG.md 0.2.35-unreleased; scan G |
| BRIDGE-WM-WAIT | Session bridge one-shot 25 s WM wait | shell / session | bridge one-shot WM wait | — | — | scout residual; no landed fix | OPEN | CHANGELOG.md 0.2.35-unreleased |
| NESTED-FALLBACK-REAP | Nested-fallback child cleanup | shell / session | nested-fallback child cleanup | — | — | scout residual; no landed fix | OPEN | CHANGELOG.md 0.2.35-unreleased |
| BUSCTL-ELOGIND | `busctl` absent on elogind hosts | shell / session | `busctl` probe | — | — | scout residual; no landed fix | OPEN | CHANGELOG.md 0.2.35-unreleased |
| EXCL-LAYER-PIN | Exclusive layer pins focus only while mapped; popup dismissal and grab no longer steal exclusive-layer focus; subsurface press focuses layer root | wm-wayland/layer, wm-wayland/handlers | exclusive-layer focus pin, popup dismissal, subsurface press | 0.2.35 `7f6cf1414` | — | verified-code: unit/gate scope as reported for this wave; runtime-proof: UNVERIFIED | WIRED | CHANGELOG.md 0.2.35-unreleased |
| STALE-SWALLOW-KEY | Stale swallowed shortcut key cleared on release during lock and on logind pause | wm-wayland/input | swallowed shortcut key clear on release | 0.2.35 `443aae6cd` | — | verified-code: release-time clear in lock and pause paths; runtime-proof: UNVERIFIED | WIRED | CHANGELOG.md 0.2.35-unreleased |
| DND-ICON | Drag-and-drop icon drawn at the pointer | wm-wayland/render | DnD icon draw | 0.2.35 `7e0726544` | — | verified-code: icon drawn; attach offset is still 0,0 (see DND-ICON-OFFSET); runtime-proof: UNVERIFIED | WIRED | CHANGELOG.md 0.2.35-unreleased |
| DND-ICON-OFFSET | DnD icon attach offset | wm-wayland/render | DnD icon attach offset | — | — | attach offset stays 0,0; needs the commit hook to set the offset | OPEN | DND-ICON row |
| MATCHED-HARNESS-FIX | Matched-latency harness: XTEST injects into the correct display, winit motion counted, stale helper rejected | perf harness | `scripts/perf/matched-latency`, input helper | 0.2.35 `a1fae7c41` | — | verified-code: fixture 17/17 (unit scope only); runtime-proof: no valid pair produced, UNVERIFIED | WIRED | LAT-MEASURE row; NEG-05 |
| REFLOW-CLAMP | Reflow clamps the pointer to the output layout, not the primary output (multi-monitor) | wm-wayland/pointer | reflow pointer clamp | 0.2.35 `553f8ca49` | — | verified-code: clamp to layout bounds; multi-monitor runtime-proof: UNVERIFIED | WIRED | CHANGELOG.md 0.2.35-unreleased |
| SESSION-REGISTRY-START | Session registry entries carry process start time; dead sessions pruned before capture so crashed values are never restored | shell / session | session registry start time, pre-capture prune | 0.2.35 `93025ddd8` | — | verified-code: unit/gate scope; runtime-proof: UNVERIFIED | WIRED | CHANGELOG.md 0.2.35-unreleased |
| TOUCH-TABLET | Seat has no touch: tablet and gesture events are dropped (state/mod.rs add_keyboard and add_pointer only) | wm-wayland/input | `state/mod.rs` seat setup, `add_keyboard`, `add_pointer` | — | — | scan F: no touch, tablet or gesture seat capability registered; events dropped | OPEN | scan F |
| XDND-CROSS | XDND absent for X11 and Wayland drags | wm-x11/xwm, wm-wayland | XDND bridge | — | — | scan F: no XDND bridge for drags between X11 and Wayland clients | OPEN | scan F |
| WLR-OUTPUT-MGMT | No wlr-output-management; only xdg-output | wm-wayland/output | output management global | — | — | scan F: output management is xdg-output only | OPEN | scan F |
| SESSION-INSTANCE-GUARD | No concurrent-session instance guard | shell / session | instance guard | — | — | scan F observation: nothing stops two sessions starting | OPEN | scan F |
| PORTAL-FALLBACK | Screenshot routed to flamewm; gtk chain probably never falls back after response 2 | shell / portal | portal backend chain | — | — | scan G: needs verification against xdg-desktop-portal backend-fallback behaviour; not verified | OPEN | scan G |
| CURSOR-FRAME-CB | Cursor frame callback may go to a dead surface (nit) | render / cursor | `render/mod.rs` ~1889 | — | — | scan F nit; not reproduced | OPEN | scan F |
| SEC-SENDER-PIN-AGENTS | polkit, BlueZ and NetworkManager agents accept calls only from the service owner; polkit pending cap | shell / polkit, bluez, nm agents | agent method sender check, polkit pending cap | 0.2.35 `bbfee90f9` | — | verified-code: unit scope, fixed; runtime-proof: UNVERIFIED | WIRED | CHANGELOG.md Unreleased; history file 0600 in same commit |
| SEC-DND-RENAME | DnD rename never replaces a symlink or racing file (NOREPLACE); compress goes through guarded args; recording only removes a file it created | wm-wayland/dnd, shell / recording | DnD rename NOREPLACE, compress guarded args, recording own-file removal | 0.2.35 `3dfc170f0` | — | verified-code: unit scope, fixed; runtime-proof: UNVERIFIED | WIRED | CHANGELOG.md Unreleased |
| SEC-LOCK-PW-WIPE | Lock wipes password copies; failure log is per-uid and O_NOFOLLOW | lock | password copy wipe, failure log open | 0.2.35 `8231a7fec` | — | verified-code: unit scope, fixed; runtime-proof: UNVERIFIED | WIRED | CHANGELOG.md Unreleased |
| INSTALLER-FIXES | Installer: root PAM, no root source build, checksum fail-closed (`--allow-unverified` opt-out), `.service` prefix rewrite, startx wrapper lookup, polkit live rule removal, uninstall manifest bounds | packaging / installer | install.sh | 0.2.35 `8231a7fec` | — | verified-code: unit and gate scope, fixed; install and uninstall runtime-proof: UNVERIFIED; root branches see INSTALL-ROOT-UNEXERCISED | WIRED | CHANGELOG.md Unreleased |
| SEC-BOUNDED-REAPS | Bounded child reaps on the shell loop and supervisor startup; device-watch stop pipe is CLOEXEC | shell / supervisor, shell / device-watch | child reap loop, supervisor startup, device-watch stop pipe | 0.2.35 `c03b173c1` | — | verified-code: unit scope, fixed; runtime-proof: UNVERIFIED | WIRED | CHANGELOG.md Unreleased |
| SEC-CTRL-SENDER | Control signals matched by sender; settings writes bounded to what the reader accepts; app discovery skips symlinked dirs | control-dbus, shell / settings, shell / app discovery | control signal sender match, settings size bound, app discovery symlink skip | 0.2.35 `a81856f94` | — | verified-code: unit scope, fixed; runtime-proof: UNVERIFIED | WIRED | CHANGELOG.md Unreleased; app_catalog.rs mtime walker left OPEN (APP-CATALOG-MTIME-SYMLINK) |
| SEC-X11-DESKTOP-PROP-CAP | X11 desktop client property reads capped at 1024/4096 words; over-cap reads report `truncated_text` | wm-x11/desktop | client property read helpers, `truncated_text` | 0.2.35 `33ab44cc9` | — | verified-code: unit scope, fixed; runtime-proof: UNVERIFIED | WIRED | CHANGELOG.md Unreleased |
| X11-KBD-GRAB-ORDER | X11 keyboard grab recorded before the pointer warp | wm-x11 | keyboard grab record, pointer warp | 0.2.35 `33ab44cc9` | — | verified-code: ordering unit scope; runtime-proof: UNVERIFIED | WIRED | CHANGELOG.md Unreleased |
| SEC-TERM-OSC-CAP | Terminal OSC total capped at 4096 bytes, title capped at 256 | terminal | OSC total and title caps | 0.2.35 `38a50ec1f` | — | verified-code: unit scope, fixed; runtime-proof: UNVERIFIED | WIRED | CHANGELOG.md Unreleased |
| SEC-MODEL-DL-LIMITS | Assistant model download has `--max-filesize`, `--max-time` and a stall guard | assistant | model download args, stall guard | 0.2.35 `38a50ec1f` | — | verified-code: unit scope, fixed; live download runtime-proof: UNVERIFIED | WIRED | CHANGELOG.md Unreleased |
| WL-ACTIVATION-TOKEN-PRUNE | Wayland activation tokens pruned after 30 s and capped at 256 | wm-wayland/activation | activation token store, prune, cap | 0.2.35 `34c9a9b88` | — | verified-code: unit scope, fixed; runtime-proof: UNVERIFIED | WIRED | CHANGELOG.md Unreleased |
| WL-IDLE-INHIBIT-WEAK | Idle inhibitors hold weak surface references and prune on surface death | wm-wayland/idle | idle inhibitor store, prune on death | 0.2.35 `34c9a9b88` | — | verified-code: unit scope, fixed; runtime-proof: UNVERIFIED; consumer gap stays in IDLE-INHIBIT (OPEN) | WIRED | CHANGELOG.md Unreleased; IDLE-INHIBIT row |
| X11-NET-WM-STATE-CAP | X11 `_NET_WM_STATE` read capped at 64 atoms | wm-x11 | `_NET_WM_STATE` read cap | — | — | severity low; scouting, no landed fix; a capped read can truncate state | OPEN | review of 0.2.35 wave |
| X11-TITLE-CAP | X11 title read capped at 256 longs | wm-x11 | title read cap | — | — | severity low; scouting, no landed fix | OPEN | review of 0.2.35 wave |
| CLAIM-COMPOSITOR-LEAK | `claim_compositor` leaks a window on the error path | wm-x11 | `claim_compositor` error path | — | — | severity low; scouting, no landed fix | OPEN | review of 0.2.35 wave |
| UNBOUNDED-READ-DESKTOP | Unbounded `read_to_string` for `.desktop`, mimeapps and frecency files (explorer mime.rs, applications desktop_entry.rs, finder quick.rs) | explorer, applications, finder | `read_to_string` in mime.rs, desktop_entry.rs, quick.rs | — | — | severity low; scouting, no landed fix | OPEN | review of 0.2.35 wave |
| LOCK-FAILLOG-OWNER | Lock failure log has no owner check on a pre-existing per-uid file | lock | failure log open, pre-existing file | — | — | severity low; scouting, no landed fix; O_NOFOLLOW fixed in SEC-LOCK-PW-WIPE, owner check missing | OPEN | review of 0.2.35 wave |
| SHOT-SYMLINK-RACE | Screenshot symlink planted between claim and ffmpeg open | shell / recording | screenshot claim to ffmpeg open | — | — | severity low; same-uid race; scouting, no landed fix | OPEN | review of 0.2.35 wave |
| LOGOUT-DESCENDANTS | Logout signals only the direct child; descendants survive | shell / supervision | `supervision.rs` `stop_role` | — | — | severity low; needs process-group design and runtime proof | OPEN | review of 0.2.35 wave |
| HOTKEY-CAPTURE-BEGIN | Hotkey capture Begin has no Busy or expiry, so a same-uid client can hold it | control-dbus | `control-dbus` lib.rs 143-165 | — | — | severity low; same-uid trust boundary | OPEN | review of 0.2.35 wave |
| POWER-CALLER-CHECK | Power actions have no caller check (same-uid trust boundary) | shell / power | power action dispatch | — | — | severity low; consider polkit | OPEN | review of 0.2.35 wave |
| PEER-EXTRA-ARGS | Peer `extra_args` appended to launches | shell / exec | `exec_line.rs` 113 | — | — | severity low; scouting, no landed fix | OPEN | review of 0.2.35 wave |
| APP-CATALOG-MTIME-SYMLINK | `app_catalog.rs` ~279 mtime walker still follows symlinks | shell / app discovery | mtime walker | — | — | severity low; SEC-CTRL-SENDER skips symlinked dirs in discovery only | OPEN | review of 0.2.35 wave |
| CHILDPIPE-WAIT-TEST | ChildPipe wait timeout has no unit test | shell | ChildPipe wait timeout | — | — | severity low; needs a stuck-child test | OPEN | review of 0.2.35 wave |
| INSTALL-ROOT-UNEXERCISED | `install.sh` root-mode branches unexercised | packaging / installer | install.sh root branches | — | — | severity low; needs root install run | OPEN | INSTALLER-FIXES row |
| XDG-ACTIVATION-SERIAL | xdg-activation serial not validated; compositor keeps no ring of issued serials | wm-wayland/activation, wm-wayland/input | `input/keyboard.rs`, `buttons.rs`, `pointer.rs` send sites | — | — | severity medium; needs an issued-serial ring at the send sites; no landed fix | OPEN | review of 0.2.35 wave |
| WLR-SCREENCOPY-EXPOSED | wlr-screencopy global exposed to all clients without consent or security-context filter | wm-wayland/screencopy | screencopy global registration | — | — | severity medium; tie to REC-03-REAL (ScreenCast provider and consent); no landed fix | OPEN | review of 0.2.35 wave |
| EXT-FOREIGN-TOPLEVEL-UNLOCKED | ext-foreign-toplevel-list global exposed to all clients while unlocked | wm-wayland/foreign-toplevel | foreign-toplevel-list global | — | — | severity low-medium; filter to taskbar-class clients; no landed fix | OPEN | review of 0.2.35 wave |
| E2E-SKIP-PASSES | e2e tests print "skipped" and pass when a dependency is missing: integrations-linux `e2e_tests.rs` 207 and 386, network_manager, bluetooth_agent, polkit_agent, flamewm-clipboard `tests/two_instances.rs`, screenshot `portal.rs` | test harness | skip-and-pass branches | — | — | severity not rated; add `FLAMEWM_REQUIRE_E2E` fail mode and a skip count; no landed fix | OPEN | review of 0.2.35 wave |
| E2E-FIXED-SLEEPS | Fixed sleeps: notifications `e2e_tests.rs:339`, lock `run/tests.rs:287`, applications `tests.rs:11` and `290` | test harness | fixed `sleep` in tests | — | — | severity not rated; timing-flake risk; no landed fix | OPEN | review of 0.2.35 wave |
| SCAN-GAP-SHM-SIGBUS | Unscanned: shm truncated-pool SIGBUS | wm-wayland/shm | shm pool truncation path | — | — | scan gap; not audited, no verdict | OPEN | review of 0.2.35 wave |
| SCAN-GAP-PROTO-MISC | Unscanned: viewporter, cursor-shape, xdg-decoration | wm-wayland | viewporter, cursor-shape, xdg-decoration handlers | — | — | scan gap; not audited, no verdict | OPEN | review of 0.2.35 wave |
| SCAN-GAP-ASSIST-REMOTE | Unscanned: assistant `hermes.rs` and `openai.rs`; remote-fs decoder; conversion-core write path | assistant, remote-fs, conversion-core | `hermes.rs`, `openai.rs`, remote-fs decoder, conversion-core write path | — | — | scan gap; not audited, no verdict | OPEN | review of 0.2.35 wave |
| SCAN-GAP-SHELL-CRATE | shell crate only spot-checked | shell | shell crate | — | — | scan gap; spot checks only, no full scan | OPEN | review of 0.2.35 wave |
| TRAY-SENDER-CAP | Tray items capped per sender (`MAX_ITEMS_PER_SENDER` = 4; `RegistryError::SenderFull`) | shell / tray | `MAX_ITEMS_PER_SENDER`, `RegistryError::SenderFull` | unreleased `631503283` | — | verified-code: unit-verified, 894 tray+shell tests; runtime-proof: UNVERIFIED | WIRED | CHANGELOG.md Unreleased |
| DBUSMENU-NODE-BUDGET | dbusmenu layout node budget (4096) | shell / tray | dbusmenu layout node budget | unreleased `631503283` | — | verified-code: unit-verified, 894 tray+shell tests; runtime-proof: UNVERIFIED | WIRED | CHANGELOG.md Unreleased |
| TRAY-ICONNAME-PATH | Path-like tray `IconName` values are dropped | shell / tray | tray `IconName` validation | unreleased `631503283` | — | verified-code: unit-verified, 894 tray+shell tests; runtime-proof: UNVERIFIED | WIRED | CHANGELOG.md Unreleased |
| SETTINGS-GPU-PROBE-UI | Settings GPU probe `run_probe_child` runs synchronously on the UI thread, up to 10 s (`app_impl_1.rs` ~971, `render_backend_row.rs` 41-76) | settings | `run_probe_child` call from GPU backend row | — | — | severity low-medium; UI-thread stall up to 10 s; move to a worker, no landed fix | OPEN | review of 0.2.35 wave |
| SETTINGS-FONT-SCAN-UI | Settings font scan runs `run_fc_list` and a directory walk on the UI thread (`installed_fonts.rs` 297, `app_impl_2.rs` 12/616/623) | settings | `run_fc_list`, font directory walk | — | — | severity low; UI-thread blocking I/O; move to a worker, no landed fix | OPEN | review of 0.2.35 wave |
| TM-KILL-PID-REUSE | Task-manager kill and renice check-then-act on a bare PID (`model.rs` 763-787); fix via `pidfd_open`, start-time verify and `pidfd_send_signal` | task-manager | `model.rs` kill/renice path | — | — | severity low; PID reuse race; no landed fix | OPEN | review of 0.2.35 wave |
| ARK-AI-DEFAULT-OFF | ARK AI assistant disabled by default | assistant / product config | `product.rs` `assistant_enabled` = false (matches README) | unreleased `f5c3c1805` | — | verified-code: unit-verified default; runtime-proof: UNVERIFIED | WIRED | CHANGELOG.md Unreleased |
| DEBUG-LOG-MODE | Debug and profile logs created 0600; no `.debug` directory while disabled | assistant / logging | debug and profile log open modes, debug dir creation gate | unreleased `f5c3c1805` | — | verified-code: unit-verified; runtime-proof: UNVERIFIED | WIRED | CHANGELOG.md Unreleased |
| NOTIF-IMAGE-DECODE | Notification image decoded after admission; open uses O_NONBLOCK\|O_NOFOLLOW so FIFOs and symlinks cannot block or redirect the read | shell / notifications | image decode admission, notification image open | unreleased `1d12e0179` | — | verified-code: unit-verified; runtime-proof: UNVERIFIED | WIRED | CHANGELOG.md Unreleased |
| NOTIF-ACTION-CAPS | Notification action key capped at 64, label at 256 | shell / notifications | action key and label caps | unreleased `1d12e0179` | — | verified-code: unit-verified; runtime-proof: UNVERIFIED | WIRED | CHANGELOG.md Unreleased |
| MPRIS-CAPS | MPRIS players capped at 32; strings capped at 256 characters | shell / media | MPRIS player cap, string cap | unreleased `1d12e0179` | — | verified-code: unit-verified; runtime-proof: UNVERIFIED | WIRED | CHANGELOG.md Unreleased |
| BT-CACHE-CAPS | Bluetooth name cache capped at 64; PIN text capped at 32 | shell / bluetooth | name cache cap, PIN text cap | unreleased `1d12e0179` | — | verified-code: unit-verified; runtime-proof: UNVERIFIED | WIRED | CHANGELOG.md Unreleased |
| ARK-AI-SHARED-KEY | Compiled-in shared ARK AI key; key rotation is USER-OWNED; ship an empty default that requires the user's own key | assistant-core | `assistant-core/src/ark.rs:8` | — | — | severity medium; key rotation USER-OWNED; no landed fix | OPEN | review of unreleased wave |
| NOTIF-SENDER-OWNERSHIP | Notification `replaces_id` and close accepted from other senders; critical toasts not protected | shell / notifications | replaces_id and close handling | — | — | severity medium-low; design question; no landed fix | OPEN | review of unreleased wave |
| NOTIF-HISTORY-PLAINTEXT | Notification history persists plaintext bodies including OTPs with no age retention | shell / notifications | history persistence | — | — | severity low-medium; add age cap and per-app opt-out; no landed fix | OPEN | review of unreleased wave |
| REMOVABLE-MOUNT-KEY | `removable_mounts` auto-mount keyed on filesystem UUID only; known set and state file uncapped; serial and model not pinned | shell / removable | removable_mounts known set, state file | — | — | severity low-medium; pin serial and model; cap set and file; no landed fix | OPEN | review of unreleased wave |
| NOTIF-GET-ITEMS-CLONE | `notifications.rs` `get_items()` clones image data before caps are applied | shell / notifications | `get_items()` | — | — | severity low; needs redesign; no landed fix | OPEN | review of unreleased wave |
| RENDER-COMPILER-PATHS | render-compiler `@import` and image refs accept `..` and absolute paths; no size cap (build-time only) | render-compiler | `@import` and image ref resolution | — | — | severity low; build-time only; no landed fix | OPEN | review of unreleased wave |
| PROFILER-TRUNCATE-MODE | `flamewm-profiler` `truncate_profile_log_once` opens without an explicit mode | flamewm-profiler | `truncate_profile_log_once` | — | — | severity low; no landed fix | OPEN | review of unreleased wave |
| README-DUP-BULLET | README.md:120-121 duplicated bullet | docs | README.md lines 120-121 | — | — | severity low; docs only | OPEN | review of unreleased wave |
| UPOWER-SCAN | UPower not scanned in depth | shell / power | UPower integration | — | — | scan gap; not audited, no verdict | OPEN | review of unreleased wave |

Scan E (resource lifetimes) found nothing credible beyond SHELL-CTRL-FD.

Open rows carried from earlier waves and still unchanged: SESS-F1-UNITS, REC-03-REAL
(ScreenCast provider), DEFER-DPMS (shelved, no caller), CURSOR-IO, FULLSCREEN-HIDDEN,
PHASE-BUILD-END, LAT-MEASURE.

## D3. Scout-reported gaps — open or closed by scout, owners unassigned unless stated

No landed fix exists for any OPEN row. Scout closures carry no artifact path in this writer's brief.

| ID | Component / mechanism | Owner (typed) | Source symbol | Commit | Upstream ref | Verification scope | State | Evidence |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| SESS-F1-UNITS | Session user units | docs (scout) / unassigned | user unit files | — | — | scout gap; live systemd user session not exercised | OPEN | REC-02 (scout F1) |
| SESS-F4-INHIBIT | Suspend delay inhibitor | docs (scout) / unassigned | `logind.rs` `inhibit_sleep`, `drm/init.rs` PrepareForSleep | — | — | stale scout gap: delay inhibitor implemented (rg-verified); verified-code: source only; runtime-proof: UNVERIFIED | WIRED | REC-02 (scout F4); scan V note |
| SESS-F6-ENV | `WAYLAND_DISPLAY` / same-UID environment | docs (scout) / unassigned | session environment | — | — | scout gap; no landed fix | OPEN | REC-02 (scout F6) |
| PORTAL-PKG | Portal packaging | shell / portal | portal packaging | — | — | packaged portal files stale; no landed fix | OPEN | REC-03 (scout) |
| PORTAL-SHOT | Screenshot portal, non-interactive | shell / portal | silent Screenshot path | 0.2.35 (see D4) | — | consent gate added in code: non-interactive Screenshot refused without consent; runtime-proof UNVERIFIED | WIRED | D4 PORTAL-SCREENSHOT-CONSENT; CHANGELOG.md 0.2.35-unreleased |
| CTRL-MUT-RECONNECT | Control mutation reconnect | reactor / control | control mutation path | — | — | scout-reported; distinct from MUT-RECONNECT until scope confirmed | OPEN | scout |
| DESK-SYNC-BUS | Desktop startup synchronous bus calls | flamewm-desktop | main.rs:173, 240, 295 | — | — | blocking D-Bus on startup path | OPEN | scout |
| LAYOUT-FSYNC | Layout persistence fsync on UI thread | desktop-core | persistence.rs:202 | — | — | fsync on UI thread | OPEN | scout |
| CURSOR-IO | Cursor first-use disk I/O | render / cursor | cursor.rs:227-274 | — | — | disk I/O on first cursor use | OPEN | scout |
| FULLSCREEN-HIDDEN | Fullscreen hidden-surface element work | wm-wayland/scene | scene.rs:277-291 | — | — | element work for hidden surfaces under fullscreen | OPEN | scout |
| SOCKET-F3 | Stale Wayland socket | wm-wayland | socket cleanup | — | — | closed by scout | CLOSED | scout F3 verdict |
| DEX-F5 | dex | unassigned | dex | — | — | closed by scout | CLOSED | scout F5 verdict |

## D5. 0.2.36 candidate wave (untagged; all fixes `verified-code: unit scope; runtime-proof: UNVERIFIED`)

| ID | Component / mechanism | Owner (typed) | Source symbol | Commit | Upstream ref | Verification scope | State | Evidence |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| GAME-FAST-PATH | DRM game fast path splices one window's client run into the cached scene for pixel-only commits; kill switch `FLAMEWM_GAME_FAST_PATH=0` | wm-wayland/drm, render | `drm/mod.rs`, `render/mod.rs`, `state/redraw.rs` | 0.2.36 `9ab058275` | — | verified-code: unit scope; runtime-proof: UNVERIFIED; game CPU on real DRM USER-OWNED | WIRED | CAPTURE-FOCUS-GAME-PATH note |
| FRAME-DEBT | Frame debt accounting bounded in the same wave | wm-wayland/drm | frame debt path | 0.2.36 `9ab058275` | — | verified-code: unit scope; runtime-proof: UNVERIFIED | WIRED | 0.2.36 candidate |
| POINTER-CAPTURE-HARDEN | Pointer capture clamps to focused client rect under lock/confine or hidden cursor; kill switch `FLAMEWM_POINTER_CAPTURE_CLAMP=0` | wm-wayland/input | `input/capture.rs` | 0.2.36 `9ab058275`, `0118aaa62`, `4f6ad7b9e` | — | verified-code: unit scope (895+); runtime-proof: UNVERIFIED | WIRED | CAPTURE-FOCUS-GAME-PATH note |
| DOWNLOADS-CLIPBOARD-BOUNDED | Downloads and clipboard work bounded in the same wave (scan Y OPEN items re-checked before any claim) | shell / desktop, wm-wayland/clipboard | `flamewm-desktop/src/downloads.rs`, `protocols/clipboard.rs` | 0.2.36 `9ab058275` | — | verified-code: unit scope; runtime-proof: UNVERIFIED | WIRED | SCAN-Y-FIXES note |
| POINTER-REFOCUS | Compositor pointer re-focus under a stationary pointer; kill switch `FLAMEWM_POINTER_REFOCUS=0`; closes the CPU-RESIZE-MARQUEE-HOVER follow-up | wm-wayland/pointer | pointer refocus path | 0.2.36 `a04e1e086` | — | verified-code: unit scope; runtime-proof: UNVERIFIED | WIRED | CPU-RESIZE-MARQUEE-HOVER note |
| KEPT-FD-RESUME-RETRY | Kept-fd resume retries 5 times, bounded, no full-rebuild fallback | wm-wayland/drm | kept-fd resume retry | 0.2.36 `c301cb029` | — | verified-code: unit scope; runtime-proof: UNVERIFIED | WIRED | KEPT-FD-FULL-REBUILD-FALLBACK (OPEN) |
| MARQUEE-OVERLAY | Compositor-drawn selection ring overlay; kill switch `FLAMEWM_MARQUEE_OVERLAY=0`; capability `desktop.marquee-overlay`; closes the compositor-side marquee follow-up | wm-wayland/render, desktop | marquee overlay, capability `desktop.marquee-overlay` | 0.2.36 `c301cb029` | — | verified-code: unit scope; runtime-proof: UNVERIFIED | WIRED | CPU-RESIZE-MARQUEE-HOVER note |
| PROCESS-QUEUE-PRIORITY | Process queue priority reset | wm-wayland/state | `state/process.rs` | 0.2.36 `c301cb029` | — | verified-code: unit scope; runtime-proof: UNVERIFIED | WIRED | 0.2.36 candidate |
| SCREENSHOT-FAIL-CLOSED | Screenshot and recording fail closed when the compositor refuses capture | shell / recording, wm-wayland | capture refusal path | 0.2.36 `387826363` | — | verified-code: unit scope; runtime-proof: UNVERIFIED | WIRED | PORTAL-SCREENSHOT-CONSENT |
| STARTUP-LAUNCH-HARDEN | Startup list honours OnlyShowIn/NotShowIn; TryExec checks the exec bit; DISPLAY removed when no XWayland | shell / session, shell / exec | startup list filter, TryExec check | 0.2.36 `387826363` | — | verified-code: unit scope; runtime-proof: UNVERIFIED | WIRED | 0.2.36 candidate |
| KBD-GRAB-FOCUS-END | Keyboard move/resize grab ends on focus change | wm-wayland/input | keyboard grab, focus change | 0.2.36 `965b22177` | — | verified-code: unit scope; runtime-proof: UNVERIFIED | WIRED | 0.2.36 candidate |
| WIDGET-TICK-PLACEHOLDER | Custom desktop widgets tick and sample only used placeholders | flamewm-desktop | widget tick, sampler | 0.2.36 `162021e30` | — | verified-code: unit scope; runtime-proof: UNVERIFIED | WIRED | 0.2.36 candidate |
| ARCHIVE-EXTRACT-NOCLOBBER | Archive extract writes a no-clobber temp file with free-space and entry cap (7z path not capped; see ARCHIVE-7Z-CAP) | shell / archive | extract temp file, free-space and entry cap | 0.2.36 `28a96c4b6` | — | verified-code: unit scope; runtime-proof: UNVERIFIED | WIRED | ARCHIVE-7Z-CAP (OPEN) |
| TRASH-RESTORE-NOREPLACE | Trash restore uses NOREPLACE | shell / trash | trash restore | 0.2.36 `28a96c4b6` | — | verified-code: unit scope; runtime-proof: UNVERIFIED | WIRED | 0.2.36 candidate |
| WRAPPER-LOGOUT-ENV | Wrapper logout `UnsetAndSetEnvironment` asas signature fix | scripts / wrapper | `scripts/flamewm-wayland-session` logout | 0.2.36 `28a96c4b6` | — | verified-code: signature fix; runtime-proof: UNVERIFIED | WIRED | WRAPPER-CLEAN-EXIT-BEFORE-PRESENT (OPEN) |
| LOCK-PW-BUFFER | Lock PasswordBuffer fixed 1024 capacity, zeroed on backspace, clear and drop | lock | `PasswordBuffer` | 0.2.36 `580361322` | — | verified-code: unit scope; runtime-proof: UNVERIFIED | WIRED | SEC-LOCK-PW-WIPE |
| X11-MANAGE-TEARDOWN | X11 manage failure after frame creation tears down frame, input children and reparent | wm-x11 | manage failure path | 0.2.36 `9996ea687` | — | verified-code: unit scope; runtime-proof: UNVERIFIED | WIRED | 0.2.36 candidate |
| LOCK-POINTER-ORIGIN | Pointer over a second output while locked reaches that output's lock surface at its own origin | lock, wm-wayland | lock pointer routing | 0.2.36 `fe66a9976` | — | verified-code: unit scope; runtime-proof: UNVERIFIED | WIRED | 0.2.36 candidate |
| TERM-CSI-CAP | Terminal CSI parameters capped at 32 groups, 8 subparams, 2 intermediates | terminal | CSI parser caps | 0.2.36 `d4846b778` | — | verified-code: unit scope; runtime-proof: UNVERIFIED | WIRED | SEC-TERM-OSC-CAP |
| NOTIF-NAME-RECLAIM | Notification service reclaims its bus name after NameLost | shell / notifications | NameLost handler | 0.2.36 `d4846b778` | — | verified-code: unit scope; runtime-proof: UNVERIFIED | WIRED | 0.2.36 candidate |
| TRAY-MENU-DEADLINE | Tray menu layout wait has a 2 s deadline, one-shot reactor wake, evicts superseded layouts | shell / tray | layout wait, reactor wake | 0.2.36 `d4846b778` | — | verified-code: unit scope; runtime-proof: UNVERIFIED | WIRED | 0.2.36 candidate |
| SELECTION-RING-ONLY | Selection is a ring only; fill removed from compositor overlay, control wire, desktop and outline helpers. Overlay damage = ring strips, 0.92% of a 1000x800 rect. Never re-add a fill (user order) | wm-wayland/render, desktop | selection ring draw, damage strips | 0.2.36 `85ad09040` | — | verified-code: unit scope; runtime-proof: UNVERIFIED | WIRED | MARQUEE-OVERLAY |
| LOCK-FAIL-COUNTER-PERSIST | Lock failure counter is in-process only; PAM codes other than AUTH_ERR/USER_UNKNOWN are not counted | lock | `state.rs` failure counter, `pam.rs` code mapping | — | — | severity medium; no landed fix | OPEN | review of 0.2.36 candidate |
| LOCK-PAM-TIMEOUT | No deadline on `pam_authenticate`; a hung backend leaves the lock ignoring keys | lock | `pam.rs` `pam_authenticate` call | — | — | severity medium; needs bounded call or worker with deadline; no landed fix | OPEN | review of 0.2.36 candidate |
| WRAPPER-CLEAN-EXIT-BEFORE-PRESENT | `scripts/flamewm-wayland-session` treats rc 0 before stage=presented as success; no failure screen | scripts / wrapper | session exit handling | — | — | severity low-medium; no landed fix | OPEN | review of 0.2.36 candidate |
| ARCHIVE-7Z-CAP | `sevenz.rs` has no free-space or entry cap (zip/tar path capped in 28a96c4b6) | shell / archive | `sevenz.rs` extract | — | — | severity low-medium; no landed fix | OPEN | 28a96c4b6 note |
| KEPT-FD-FULL-REBUILD-FALLBACK | Full-rebuild fallback not built; risk of releasing the device then TakeDevice | wm-wayland/drm | kept-fd resume path | — | — | design risk; not built | OPEN | KEPT-FD-RESUME-RETRY |
| SMITHAY-CALLBACK-THROTTLE | 16 ms per-surface frame callback throttle can defer a callback with nothing re-arming a paint; DRM path same | wm-wayland/render | frame callback throttle | — | — | suspected stall; not reproduced | OPEN | review of 0.2.36 candidate |
| MATCHED-LATENCY | Matched-latency measurement, valid pair not yet produced (see LAT-MEASURE, NEG-05) | perf harness | `scripts/perf/matched-latency` | — | — | BLOCKED-HEAVY: waits on heavy.lock; unblock = valid rebuilt pair | BLOCKED | NEG-05 |
| GAME-CPU-OPENJK | Game CPU measurement with OpenJK capture | USER-OWNED | — | — | — | needs user hardware and capture | USER-OWNED | CAPTURE-FOCUS-GAME-PATH note |
| BAY-TRAIL-G5-CPU | Bay Trail / Coradir G5 CPU measurement | USER-OWNED | — | — | — | needs user hardware | USER-OWNED | CPU-RESIZE-MARQUEE-HOVER note |

## E. Negative measurements and proof gaps (must be quoted, not omitted)

- `NEG-01` Matched ABBA marquee (8.2): 6 usable pairs, mean Δ **+0.225 pp** render share,
  95 % CI **[-1.67, +2.12]**, 3/6 pairs favour candidate — **no defensible gain**;
  `benchmarked=no`, `measured=attempted-no-gain`. Evidence: `matched-0.2.18-0.2.24-verdict.md`.
- `NEG-02` Capability is not presentation: preflight saw 2 cards, 2 render nodes, 2
  connectors and active logind, but no Runtime cell flipped — VRR, scanout, multi-GPU,
  Firefox, Steam, logout and live-session behaviour remain unverified. Hardware proof is
  `USER-OWNED` (safe console arrangement, real display, installed browsers).
  Evidence: `DRM-PREFLIGHT-0.2.24.md`, `LIVE-MATRIX.md` §Unverified scenarios.
- `NEG-03` Stale harness FAILs in DEB acceptance are stale rules, not package defects;
  historical 56/56, 150/150, 12/12 counts are superseded. Evidence: `DEB-ACCEPTANCE-TRIAGE.md`,
  `LIVE-MATRIX.md` §Historical claims.
- `NEG-04` Source presence, wiring and unit tests are never labelled hardware proof;
  every row in section B stays `WIRED` or `BLOCKED` until a fresh runtime run exists.
- `NEG-05` Matched-latency trials 0232, 0233 and 0234 are INVALID: no `xtest_rc`, dirty
  tree, no epoch fields, compositor `motion_events_s=0`. The baseline lacks phase probes, so
  its phase values are unavailable, not zero. Verdict: NO-GAIN / insufficient evidence.
  Evidence: `docs/perf-loop/evidence/matched-latency-0232-0233/`,
  `docs/perf-loop/evidence/matched-latency-0233-0234/`. Compositor saw `motion_events_s=0`
  in those trials; root cause now identified (wrong display, DRM-only counter, stale helper; see LAT-MEASURE), so LAT-MEASURE stays OPEN until a rebuilt valid pair exists.
- `NEG-06` Gate limits, 0.2.35 wave: `cargo clippy --workspace --all-targets --all-features
  -- -D warnings` fails with 11+ pre-existing `flamewm-api` lints (toolchain drift, unchanged
  since `50f46ee21`; not churned in this wave). The `--all-features` test build was
  uncompilable (`flamewm-lock` `wl_buffer` non-exhaustive) and is fixed in `7708bc5e9`.
  The v0.2.34 DRM+multi-GPU count of 7645 was not reproduced; the 0.2.35 wave records no new
  test totals. Evidence: CHANGELOG.md 0.2.35-unreleased.
- `REG-01` 0.2.35 post-release review (read-only, nothing run), OPEN: `flamewm-reactor`
  `ChildPipe::wait` gives up after 250 ms and `Drop` kills first, so a slow helper loses its
  exit status; fix: reap timed-out children on later ticks. `flamewm-tray` `theme_icon_name`
  drops absolute-path icon names, so path-only icons (no pixmap) show nothing; fix: route
  absolute `.png`/`.svg` through the icon resolver. Notification `image-path` refuses a
  symlinked file; fix: canonicalize then open NOFOLLOW. `assistant_taskbar_icon` still
  defaults true while the assistant is off. `sender_pin` denies calls within 1 s of a failed
  owner lookup. Scan T/U residuals: XWayland configure `value as i32`
  (`xwayland.rs` ~1546), `control/*` RefCell reentrancy unchecked, dev scripts
  (`build-iso.sh` hardcoded path, `scripts/gate` /tmp, `bash -c` in pool-run/look-capture).
- `REG-01` update: FIXED in code (unit proof, runtime UNVERIFIED): `ChildPipe::wait` no longer kills on timeout and `Drop` hands a live child to a bounded 5 s reaper thread; notification `image-path` canonicalizes then opens NOFOLLOW (symlink to a regular image decodes, FIFO/dir/dangling refused). STILL OPEN: path-only tray icons (needs a size-capped, NOFOLLOW file-icon path in `integrations-linux` icons decode plus the shell worker); `assistant_taskbar_icon` default is harmless because the shell ANDs it with `assistant.enabled`; `sender_pin` 1 s retry window.
- `DRM-RESUME-FD` scan V, WIRED (unit proof, runtime UNVERIFIED): `drm/resume.rs` `rebuild()` now removes the previous DRM notifier source before inserting the new one, so each rebuilding resume no longer leaks an fd and a calloop source. Scan V also confirmed `SESS-F6-ENV` in source, found `SESS-F4-INHIBIT` stale (the delay inhibitor exists in `logind.rs`/`drm/init.rs`), and found the screenshot portal `gtk` fallback unreachable (fail-closed, intended).
- `SCAN-Y-FIXES` WIRED (unit proof 1721 pass wm-wayland multi-gpu + shell, runtime UNVERIFIED): control D-Bus `turn()` drain capped at 8 passes / 4 ms (`control/service.rs`); shell custom start icon opened O_NONBLOCK + fstat regular-file check + capped read (`settings_projection/start.rs`; a hung network mount can still block in open); signal-program worker waits max 30 s then kills, queue bounded at 16 (`state/process.rs`). OPEN from scan Y: desktop Downloads baseline `read_dir` on UI thread, inotify drain without iteration cap (`flamewm-desktop/src/downloads.rs`), clipboard paste writer thread per request without timeout (`protocols/clipboard.rs:454`). Scans W and X: no defects in the paths read (W partial).
- `SCAN-Z-FIXES` WIRED (unit proof, wm-wayland multi-gpu 862 pass, runtime UNVERIFIED): primary `work_area()` now clamps the layer exclusive zone and struts in i64 into the output (smithay's arrange wraps in release for exclusive_zone near i32::MAX; `output_layout.rs`, `state/mod.rs`); pressing an on-demand layer no longer steals keyboard focus from a live exclusive layer (`state/focus.rs`); a locked-pointer cursor hint is stored only while the constraint is active so an unfocused client cannot warp the cursor (`handlers.rs`). Known trade-off: a hint committed after a focus-loss deactivation is dropped.
- `CPU-RESIZE-MARQUEE-HOVER` `bb2082bc4`, `0fad0c204`: resize outline ring paints in the cursor-only path (kill switch `FLAMEWM_RESIZE_RING_FAST=0`, scrub repaint on release, `ring_cursor_only_s`/`ring_full_scene_s` counters); desktop marquee keeps Region planning between frames with an exact-strip cost gate (kill switch `FLAMEWM_REGION_BASE_LATCH=0`, gesture-end scrub, `FLAMEWM_PLAN counters`); X11 UI hover on EnterNotify and after relayout. Unit proof: wm-wayland 868, render-x11 568. Runtime: user confirmed the nested session looks and behaves correctly (visual, hover); CPU ratio on Bay Trail UNVERIFIED (user hardware). OPEN follow-ups: compositor-side marquee overlay sharing the ring renderer; compositor pointer re-focus under a stationary cursor after map/unmap; relayout-found hover does not fire the owner Hover action until next motion.
- `CAPTURE-FOCUS-GAME-PATH` `0118aaa62`, `4f6ad7b9e` (wm-wayland multi-gpu unit proof 895+, runtime UNVERIFIED): pointer capture clamps to the focused window's client rect while a lock/confine is active or the focused client hid its cursor, warped lock hint delivered at the corrected point (`input/capture.rs`, kill switch `FLAMEWM_POINTER_CAPTURE_CLAMP=0`); decorated windows resize from the titlebar top only (`model/geometry.rs`); X input focus is asserted on every activation and the stale latch cleared on unmanaged unmap (`xwayland.rs`, `popup_grab.rs`, `control/switcher.rs`, `state/focus.rs`); DRM game fast path splices one window's client run into the cached scene for pixel-only commits, wakes only overlapping outputs, frame-only commits take the cursor scope (`drm/mod.rs`, `render/mod.rs`, `state/redraw.rs`, kill switch `FLAMEWM_GAME_FAST_PATH=0`, 1 s scrub, counters `game_fast_paint_s`/`game_fast_scrub_s`). Nested winit path does not use the fast path. OPEN: measure game CPU on real DRM (user hardware) and OpenJK capture (user); drm/input.rs clamps to size-1 and can drop a pixel fraction at the output edge; blur capture of windows under the fast path unverified; pinned-exclusive-layer activation now recorded but unproven live.
- `POLKIT-SOCKET-HELPER` `dc7edcba4`, `a0bc618a8` (unit proof, runtime UNVERIFIED): polkit >= 0.121 ships a non-setuid `polkit-agent-helper-1`; the shell agent now talks to `/run/polkit/agent-helper.socket` (`<user>\n<cookie>\n`) when the helper is not setuid, fixing Steam's "Not authorized". `unwatch_window` on XWayland close is fire-and-forget.
- `COMPOSITOR-WATCHDOG` `470974ca3`, `27211111f`, `fbf26d15b`: main-loop heartbeat thread aborts a loop stalled over 8 s (`FLAMEWM_WATCHDOG_MS`, 0 disables) with a per-thread dump (tid, comm, state, wchan, syscall, shared futex waiters) and a coredumpctl hint; the session chain restarts the DRM stage after a runtime crash following `presented` (max 2 per 10 min, `session-restart.state`); a stage that ran then exited rc 1..127 is `ran_then_exit`, no recovery screen. Runtime UNVERIFIED.
- `POINTER-CAPTURE-DEADLOCK` `fbf26d15b`: root cause of the Steam-xterm / game-exit freeze (wchan `futex_do_wait`): `SeatHandler::cursor_image` ran inside smithay's `PointerHandle` mutex and `on_client_cursor_image` re-locked it (`current_focus`, `apply_pointer_capture`), introduced by `0118aaa62`. The callback now only records state (`pointer_focus_surface`, `capture_resync_pending`); `drain_capture_resync` runs from the input path and `refocus_under_cursor`. Source-scan unit test guards it. Runtime UNVERIFIED.
- `RING-OVERLAY-RECODE` `fbf26d15b`: move, resize and selection previews share one `RingOverlay` (cached corner tiles, in-place solid edges, zero per-motion raster); marquee wire coalesced to 16 ms with a loop wake at the deferred deadline. Ring only, never a fill. CPU/XWayland numbers UNMEASURED (USER-OWNED check on the Coradir).
