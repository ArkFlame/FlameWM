# FUSION-100 queue (2026-12-10, post 0.2.37 hotfix)
Rules: workers edit only their owned paths, no cargo/git. Cargo owner = orchestrator.
Active cohort C1 (12 agents): Q01 crash-dialog/session-failure surface (scripts/flamewm-session-*, flamewm-wm-wayland/src/watchdog.rs);
Q02 icon cache trim (flamewm-shell/src/icon_loader.rs); Q03 explorer navigation double discovery (flamewm-explorer/src/navigation.rs);
Q04 platform services/windows.rs double snapshot; Q05 shell runtime/mod.rs double workspace_snapshot; Q06 Alt+Tab switch_window query_tree (flamewm-wm-x11 switcher);
Q07 notification_host 15ms poll (flamewm-shell/src/notification_host.rs); Q08 dock.rs idle wakeups; Q09 DRM DPMS/idle wakeups (drm/outputs.rs);
Q10 PipeWire/portal idle cost (flamewm-portal*); Q11 settings load/persist blocking IO (flamewm-settings-core); Q12 task-manager polling (flamewm-task-manager/src/model.rs).
Pending uncommitted (need cargo gates): wm-x11 batching, shell weather gate, applications catalog throttle (tested), fsgrid harness.
Backlog: E001-E200 per brief; refill on each completion.
