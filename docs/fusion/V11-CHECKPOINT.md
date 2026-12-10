# V11 checkpoint
- Closed stale gate shell bc08vii1e: owner chain claude(2141886)->zsh(710171)->cargo test 710179 (cwd repo, args matched) + hung flamewm_shell test 728231 (74 min, superseded by green full run). SIGTERM sent to 728231/710179; both and 710171 exited. Logs retained in scratchpad t-b.log.
- V10 delivered (v0.2.39). Reconstructed from git: HEAD 0894be137.
- 2026-12-10 cohort1 pushed 4c17dbb65; cohort2 (ring splice, blur slice1) pushed after. Tests wm-wayland 1682/0. All runtime/hardware UNVERIFIED.
- Open decisions: ring above opaque fullscreen window (pre-existing misplacement); first-open 150 ms HOLD_DELAY in shell switcher; Wayland Alt+Tab invisibility cause still unknown (needs live capture).
- Next units: blur slice 2 (GlesTexture ping-pong + BlurElement + consumer wiring), titlebar/per-consumer capture, pacing review + VRR min-Hz bound + retry-budget guard, batched document write API, region paint at ui_scale!=1, KMS cursor plane, IN_FENCE_FD, runtime capture harness for marquee/hover/Alt+Tab.
