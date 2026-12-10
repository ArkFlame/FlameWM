# Hunk: xwayland claim semantics (owner: xwayland.rs)

Source: `crates/flamewm-wm-wayland/src/xwayland.rs` (owned by this task).

## docs/ENGINEERING_LEDGER.md line 197 (CLAIM-COMPOSITOR-LEAK)

Change status OPEN -> FIXED, evidence: `claim_compositor` now calls `discard_owner_window`
on every error path after the owner window is created (send error, reply error, refusal).

## Behaviour note for the ledger owner

`claim_compositor` still takes `_NET_WM_CM_S0` unconditionally (wlroots `xwm.c` and
xwayland-satellite do the same). A live foreign owner is displaced (SelectionClear) and is
logged as "displaced foreign owner 0x..". A refused request is logged as "refused; X server
kept owner ...". The previous log "already owned" was misleading and is gone.

Verification status: NOT COMPILED, NOT TESTED (task rule: no cargo). Unit tests added in
`compositor_claim_tests`; run them through the normal gate.
