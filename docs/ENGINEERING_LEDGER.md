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

Verification scale (R1–R8 slice, uncommitted on the 0.2.32 tree; base `1a2aafd8f` /
`cd92eeed`): default **7549** tests, feature-enabled **7640** tests, both cargo checks
clean. Earlier landed 0.2.32 gate: 7518 / 7607 tests (`CHANGELOG.md`); current-wave
182 suites / 7454 tests and targeted `assistant+lock+applications` 314/314
(`LIVE-MATRIX.md`). All are test evidence only; none is hardware proof. New rows carry
commit `uncommitted, gate 0.2.32-tree` until the primary commits them.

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

## A2. R1–R8 slice — landed, gate clean, awaiting primary commit

New rows use commit `uncommitted, gate 0.2.32-tree` (base `1a2aafd8f` / `cd92eeed`)
until the primary commits them. This is test evidence only; no row here is runtime or
hardware proof.

| ID | Component / mechanism | Owner (typed) | Source symbol | Commit | Upstream ref | Verification scope | State | Evidence |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| R1-BRIGHT | Async brightness writes | shell / dbus | nonblocking `BusPump::send`, per-write seq, absolute deadline, rapid-key accumulation | uncommitted, gate 0.2.32-tree | R1 | default 7549 / feature 7640, both checks clean | CLOSED | CHANGELOG.md (0.2.32-tree) |
| R6-DBUS-SYNC | Shell synchronous D-Bus removal | shell / dbus | quick-control open, weather, stale-recovery call sites | uncommitted, gate 0.2.32-tree | R6 | default 7549 / feature 7640, both checks clean | CLOSED | CHANGELOG.md (0.2.32-tree) |
| LOCK-PDEATHSIG | Orphaned-lock child termination | wm-x11 / reactor | `PDEATHSIG` on lock child | uncommitted, gate 0.2.32-tree | — | gate clean | CLOSED | CHANGELOG.md (0.2.32-tree) |
| PORTAL-ADV | Portal ScreenCast advertisement removal and desktop identity | shell / portal | ScreenCast advertisement removal, `XDG_CURRENT_DESKTOP` correction | uncommitted, gate 0.2.32-tree | — | 8/8 routing checks + gate; real backends stay open | CLOSED | CHANGELOG.md (0.2.32-tree) |
| KDE-IDENTITY | Empty `KDE_*` identity removal | shell / dbus | `KDE_*` identity fields | uncommitted, gate 0.2.32-tree | — | gate clean | CLOSED | CHANGELOG.md (0.2.32-tree) |
| POLKIT-REAP | Polkit child reaping | reactor / polkit | polkit child watch and reap | uncommitted, gate 0.2.32-tree | — | gate clean | CLOSED | CHANGELOG.md (0.2.32-tree) |
| PROF-RINGS | Profiler p99 / phase-latency rings and report labels | flamewm-profiler | p99 ring, phase-latency ring, report labels | uncommitted, gate 0.2.32-tree | — | gate clean; recording only, no measurement claim | CLOSED | CHANGELOG.md (0.2.32-tree) |
| PHASE-PROBES | Phase probes | flamewm-profiler / wm-wayland | `input_dispatch`, `dispatch_scene`, `scene_flip` | uncommitted, gate 0.2.32-tree | — | gate clean; no physical photon proof | CLOSED | CHANGELOG.md (0.2.32-tree) |
| LAT-HARNESS | Matched-latency harness | perf harness | matched-latency script under `scripts/perf` | uncommitted, gate 0.2.32-tree | — | harness exists and is gated; measurement not executed | CLOSED | CHANGELOG.md (0.2.32-tree) |
| XINJECT-TS | Inject timestamps | perf harness | `xinject` inject timestamps | uncommitted, gate 0.2.32-tree | — | gate clean | CLOSED | CHANGELOG.md (0.2.32-tree) |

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
| DEFER-DPMS | DPMS-off gating | wm-wayland/drm | DPMS gate | 0.2.25 `60a8d1e1e` | — | deferred, not implemented | OPEN | LIVE-MATRIX.md §Fresh evidence |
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
| RESP-01 | Physical input-to-photon latency | docs (scout) / unassigned | `input_dispatch` → `dispatch_scene` → `scene_flip` probes | uncommitted, gate 0.2.32-tree | KDE / cosmic precedent, read-only | probes + matched-latency harness landed; physical measurement not executed | USER-OWNED — needs physical display and input-to-photon capture | docs/BACKLOG.md, PHASE-PROBES row |
| RESP-02 | Stroke / drawing damage scoping | render-x11 / render-core | XOR stroke-coverage damage + independent analytic oracle | uncommitted, gate 0.2.32-tree | — | unit with independent oracle + gate | CLOSED | CHANGELOG.md (0.2.32-tree) |
| REC-01 | DRM recovery steps 1–4 | wm-wayland/drm | vblank/`frame_submitted` gating + generation; generation-tagged removable timers; device-loss epoch quiescence; per-output retry escalation + `last_good_mode` rollback | uncommitted, gate 0.2.32-tree | — | compile + unit + gate; no fault injection | CLOSED | CHANGELOG.md (0.2.32-tree) |
| REC-01-PROOF | Real DRM/KMS vblank and fault proof | docs (scout) / unassigned | DRM vblank and device-loss paths | — | — | no fault-injection or KMS vblank run | BLOCKED — console takeover unsafe; unblock with safe console + real vblank/fault capture | DRM-PREFLIGHT-0.2.24.md, docs/SESSION-RECOVERY.md |
| REC-02 | Session / systemd integration | docs (scout) / unassigned | logind session path | — | — | handoff topic; live logind not exercised | OPEN | docs/BACKLOG.md, docs/SESSION-LOGOUT.md |
| REC-03 | Portal ScreenCast advertisement removal | shell / portal | ScreenCast advertisement, `XDG_CURRENT_DESKTOP` routing | uncommitted, gate 0.2.32-tree | — | 8/8 routing checks + gate; real backend not exercised | CLOSED | CHANGELOG.md (0.2.32-tree) |
| REC-03-REAL | Real portal backends / PipeWire | docs (scout) / unassigned | portal ScreenCast stream owner | — | `.vendor/cosmic-epoch` (idea only) | no real backend or PipeWire stream proof | BLOCKED — no real portal backend in the harness; unblock with a real portal + PipeWire capture run | docs/perf-loop/evidence/BROWSER-GATE-FEASIBILITY.md |
| REC-04 | Service freshness (launcher / catalog) | docs (scout) / unassigned | catalog refresh path | — | — | handoff topic; unit only where landed | OPEN | docs/BACKLOG.md, docs/backlog/remaining-audit.md |
| RESP-03 | PSS attribution gap (~40 MB heap/anon) | docs (scout) / unassigned | unattributed `[heap]`/`[anon]` | — | — | handoff topic; needs massif or allocation hook | OPEN | docs/PERF_HOTLIST.md row 15 |
| LAT-MEASURE | Matched latency and PSS measurement | perf harness / unassigned | matched-latency harness output | — | — | harness landed (LAT-HARNESS); measurement not executed | OPEN | docs/BACKLOG.md, LAT-HARNESS row |
| VIS-01 | Visual frame-sequence proof | docs (scout) / unassigned | visual capture harness | — | — | no frame-sequence capture yet | OPEN | docs/BACKLOG.md, docs/perf-loop/LOG.md |
| LIVE-GATES | Hardware cursor / multi-output / Firefox / Steam / logout | docs (scout) / unassigned | DRM cursor path, session paths | — | — | capability only; no live runs | BLOCKED — no safe console, Firefox/Steam absent, logout ends session; unblock with user-owned live session | DRM-PREFLIGHT-0.2.24.md, LIVE-MATRIX.md §Unverified scenarios |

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
