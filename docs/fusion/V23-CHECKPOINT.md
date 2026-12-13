# V23 Checkpoint

BASE: bac1497a3 (v0.2.48 release) · HEAD at recovery: 8661a7774 · branch main
Provider mix (user supersession 2026-12-13): half Muse Ember 1.1 Free
(`opencode-go/muse-ember-1.1-free`), half GPT-6 Luna (`openai/gpt-6-luna`,
verified via opencode models). No other models. Refills alternate to keep ~half.
Rules: ABSOLUTE SOURCE ONLY — no build/check/test/run/launch/package. All
commits UNBUILT/UNTESTED. Push only via authorized source-only route; record
blocker once if guard blocks.

## Recovery reconciliation (L861-L866)
- L861 calendar PageUp/PageDown/Home: LANDED as dirty hunk in
  quick_controls/host/helper_events.rs:283-304 (parent-verified: parse_typed_key
  launcher.rs:422, calendar.apply calendar.rs:37 handles prev/next/today,
  local_date projection/clock.rs:77; returns true only for handled keys).
- L862 explorer free-space: already non-blocking (SpaceCache+worker statvfs);
  V23-09 fixed label 'left'->'free' projection.rs:198.
- L863 terminal scrollback: assigned V23-10 (running).
- L864 finder history: assigned V23-11 Luna (running).
- L865 settings search normalize: assigned V23-12 Luna (running).
- L866 tm search fold: ALREADY PRESENT app.rs:285-327 (no edit).

## Active lanes
Ember: V23-01 shell hover route, V23-02 render-x11 damage, V23-03 start ghost,
V23-06 BlueZ, V23-07 audio-helper, V23-08 task-manager, V23-10 terminal.
Luna: V23-11 finder, V23-12 settings, V23-13 widgets-core.
Returned/verified: V23-04 connections tabs (host/projection.rs), V23-05 NM
owner-replacement teardown (network_manager/reply.rs:658-689), V23-09 explorer.

## Next ready briefs (refill on terminal, disjoint paths)
Adapter identity hub (api system.rs + NM/BlueZ snapshots + projection/network.rs
row status) — parent-owned hub after V23-05/06 release. Bluetooth search filter
(template+projection/network.rs). Duplicate connected subtitle removal
(projection/network.rs:185,316). Vanish-branch teardown unify (reply.rs:643).
GameMode resource_runner R01-R05. Wayland damage H05. Tray tooltip H07.
Explorer metadata E03. Mixer shell-side A02/A03. Settings S02 hidden pages.

Deferred validation: everything UNBUILT/UNTESTED; runtime hover/gaming/
connectivity acceptance requires later authorized phase.

## Landed (parent-verified diffs, by path)
3771545 L861 calendar keys · 2bbbc09 V23-04 tabs · a109772 V23-05 NM teardown ·
4f0c0ae V23-09 explorer label · f238925 V23-02 render-x11 spans/generation ·
dd85861 V23-10 terminal scrollback · 1859242 V23-07 audio ack.
Push blocker: one `git push origin main` attempt hit pre-push guard/format
failures in unrelated files (tray_host.rs parse, system.rs/control-dbus fmt
diffs); not retried, no bypass. Local commits retained.
Running at checkpoint: Ember V23-01,03,06,08,15 · Luna V23-11,12,13,14,16.
Later: b8c79fd V23-08 TM reveal-no-alloc. V23-13 widgets-core no-code
(already-correct in desktop owner) -> V23-19 desktop/widgets. V23-14
resource_runner no-code (ctx read failure) -> V23-20 narrowed retry.
V23-18 Ember TM >40-row template+cap (parent grant ui/task-manager).
Later landings: 0c859c8 TM 256-row viewport (deferred tests app/tests.rs:164,175) ·
99c375b startup tooltip alloc gate · 36bb019 BlueZ discovery lifecycle ·
10e8b9d dock backdrop pooling (worker test hunk removed, forbidden) ·
092a3de NM snapshot.interface (deferred fixture tests.rs:212) · 7cf2e4e adapter
api fields (deferred fixtures network.rs tests :521,:1287,:1298) ·
72f2cce backdrop region clip. No-code evidence: V23-19/23 widgets already
correct, V23-29 wayland render cadence already correct, V23-31 shell audio
view has no slider mechanism in owned file. Blocked: V23-25 session-row paint
needs session selection owner (parent hub, future); Bluetooth adapter_path
population pending V23-30 lib.rs wiring.
Later: cf372ec discovery action · daf25cc routing+adapter population ·
610b57c finder frecency · 3bef23e x11 chrome cell deltas · 1dd6334 explorer
probe slot (worker test removed) · b07ec9a archiver 1M-entry refusal.
Evidence-correct no-code: settings search/core, GameMode pending+coordinator,
notifications, clipboard, screenshot, widgets, wayland cadence, clock gating
(V23-35 flawed edit reverted clean). Running: Ember 36,45,47 · Luna 46,48.
Later landings: ac0b4e9 x11 effects dedup · 1936149 downloads bound · b192dbf
imageviewer stamps · d0f8cd8+51e0062+75ef927+ac2152b session-row state/paint/
wiring · 8763f0f control-dbus sender borrow · 4620bea CSS hover removal ·
354f68e VirtualList range · e097531 selection reconcile · b99b11f grid
streaming · e37c1bd session keyboard · ecc2fa1 start-core cache borrows.
Running: Ember 76,77 · Luna 78.
Later: ce7d0e7 session Enter · 0a1e1a3 launcher OrderCache · dc5c0d0 switcher
window compare · 3cdcba2 panels scope gate · 0a0af09 clipboard list · caed506
mimeapps stamp cache · 8c632d8 settings caller gate · d7954e4 media status ·
bbcb492 network status filter-once · f10768a tray press guard.
Evidence-correct: icons cache, dock gate, weather/usage hosts, app catalog.
Running: Ember 95,97 · Luna 96.
Hover swarm (user-directed): 74e7538 dispatch gating · b2f2823 transition fold ·
720c063+1b848e6 pager retained · 025d029 region overlap guard · 582853b strip
cap bound+fallback · 443e281 task-cells signature · b6d3b04 interaction cost
bypass · 4e15a0e paint_full docs · 7ee687d dock capture docs.
Verified already-correct: panels redraw, capture consumers, present latch,
scroll memo bounds, startup callback, XWayland association, damage notify.
Running: Ember 132,134 · Luna 133.
Later: 604fa0a z-order sort skip · 548c803 set_z_index touch · 0f816e4 NodeKey
progress/family/shadow completeness. Verified: cost model 50% bound, hit-test
topmost/no-alloc, shape guards, glyph/mask bounds, backbuffer pool, geometry
reuse, resize memo safety. Signature superset kept (correctness > skip rate).
Running: Ember 146,148 · Luna 147.
