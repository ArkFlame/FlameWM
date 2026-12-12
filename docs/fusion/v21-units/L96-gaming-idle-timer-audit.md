V21-OPEN
# L96-gaming-idle-timer-audit

## Ownership
Sole writer: crates/flamewm-shell/src/app/timers.rs (rename-OSD edit by another unit is committed; re-read) and crates/flamewm-shell/src/app/idle*.rs if present. Never stop for permission.

## Mission
Audit every timer armed in app/timers.rs for the idle/gaming contract: no wake while the shell has no visible consumer (all outputs covered by fullscreen, session locked, screen off). For each timer deadline source, gate it on a single `visible_consumer` predicate (reuse an existing fullscreen/occluded flag; rg fullscreen|occluded|gaming in crates/flamewm-shell/src), and resume with one re-arm on uncover. Land the gating and list each timer changed.

## Evidence
