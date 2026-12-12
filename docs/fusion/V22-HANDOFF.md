# FlameWM V0.0.22 — Desktop FUSION execution repair (persisted 2026-12-12)

Continues V21 (docs/fusion/V21-HANDOFF.md, V21-QUEUE.md, V21-CHECKPOINT.md). No restart. Base v0.2.48/bac1497a3.

## Rules
- SOURCE ONLY: no builds/compile/cargo check/test/clippy/run/bench, no test authoring/execution, no profiling/smoke/launches/mock preview/installs/packaging/release/live system changes. Applies to parent, agents, tools, scripts, hooks, CI.
- Parent commits coherent UNBUILT/UNTESTED slices (named paths only), pushes only via authorized source-only routes; if hook/CI forbids push, commit locally, record once, continue. No bypass/force push/version bump/USB.
- Maintain 10 ACTUALLY ACTIVE workers: OpenCode gpt-6-luna, then subq-savant-1.4-free, then native Claude. Count only real runs (not monitors). Refill before review/status/commit/wait. Keep 20+ ready briefs.
- A return is not completion. Distinguish failed/blocked/researched/edited/integrated. Docs/plans are not features. Every worker edits production source, wires callers, lists exact changed paths. Two retries with no code -> split scope / change provider.
- UI: read ./FLAMEWM_V0.0.21_UI_REFERENCE.html (mirror docs/fusion/V21-UI-REFERENCE.html) before edits. Native compact reusable components; no browser runtime.
- Scope: unified Wi-Fi|Bluetooth (adapter identity, airplane/rfkill, NM secrets, BlueZ pairing/consent/trust/forget, Bluetooth tray opens Bluetooth tab), mixer Devices|Applications, Task Manager virtualized, Settings grouped search + percent sliders, P0 taskbar hover (exact old/new damage, no dwell on ordinary hover, no blur recapture/full upload), Start categories/apps single hover fill + clear previous bounds, Explorer/Finder/Terminal/widgets/GPU/idle/gaming/IPC optimizations, V20 gaps carried with quotas default off.
- Study .vendor KDE/Plasma/Kirigami/COSMIC/XFCE; record path/revision/license.
