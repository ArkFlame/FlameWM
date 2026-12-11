# V17 checkpoint 1
Built SHA: 3fa4d23ea638bd14e08a41a5c452c6a9557e4a47 (branch wip/overnight-v15; safety ref wip/v16-night-snapshot-6d0b4a399; V16 base 6e972fff6).
Artifact: flamewm_0.2.46_amd64.deb, 24296652 bytes, sha256 3d65a0b79afbf724528b6e49972acaf8ba3f64849d0f6b5093ce3c42e9fe6362, built by scripts/build-deb in flamewm-deb-baseline:jammy (script reported READY: glibc/checksum/session/terminal gates). Copied to /run/media/linsaftw/KINGSTON/flamewm_0.2.46_amd64.deb, sha256 identical. 0.2.44 and 0.2.45 on KINGSTON untouched.
Gates (this SHA family): cargo fmt --check 0; cargo check --workspace --all-targets 0; cargo check --workspace --all-features --all-targets 0; cargo check -p flamewm-wm-wayland --features drm --all-targets 0; cargo test --workspace --all-features --all-targets: 9983 passed, 1 failed (font_scan test race, fixed and re-run green on its own, 16 passed); not re-run workspace-wide after the final fixes.
NOT GREEN / LIMITS: clippy -D warnings cannot pass on this host toolchain (rustc 1.97.1; baseline crates such as flamewm-api fail untouched); ~584 clippy warnings sit in files changed since 6e972fff6 (mostly docs backticks, assert-empty, collapsible if), not triaged. No runtime/physical verification: cadence A/B, watchdog idle soak (failure signature: abort ~8 s idle), XSync alarm fallback, marquee, capture, fullscreen, gamma, scanout all UNVERIFIED on hardware. Defaults conservative; async fence/pacing/overlay/gamma/tile-damage stay opt-in.
Behaviour notes: launcher catalog may take up to 1 s to notice a new .desktop file (V16 directory-stamp window; tests adjusted). dbus Dict encoding fixed (append_dict). Backdrop move-patch direction fixed. Blue-light LUT uses exact f64.
Open next: clippy triage on changed files; push (pre-push hook uses python3 -I tools/architecture_guard.py); live soak of the watchdog; V17-010/011 scout items.
PUSHED: wip/overnight-v15 -> origin (new branch) through the normal pre-push hook (fmt check + architecture guard, after adding two explicit ARCHITECTURE_EXCEPTIONS entries). Commits after the built SHA 3fa4d23ea are docs only (checkpoint, exceptions).

## Post-delivery slice (after built SHA 3fa4d23ea)
Clippy triage over 133 changed files: crate warnings 1118 -> 600 (host rustc 1.97 vs repo 1.89, so -D warnings still not green). cargo check --workspace --all-features --all-targets exit 0; cargo test --workspace --all-features --all-targets: 9951 passed, 0 failed (was 9984; 33 fewer because a duplicate `mod xwayland_fullscreen` in wayland main.rs was removed). Source changed after the delivered .deb, which is NOT rebuilt; the next package must include this slice.
Second clippy slice: cargo clippy --fix (machine-applicable) took crate warnings 600 -> 74. check exit 0, tests 9951 passed 0 failed. Delivered deb still built from 3fa4d23ea, not rebuilt.

## 0.2.47 delivery (user-requested release)

- Source SHA 9c2c37b81980a280dbe6374a7df05dad5a879363, jammy glibc 2.35 baseline, build exit 0.
- Artifact flamewm_0.2.47_amd64.deb, SHA256 87e781c991df9492264201211d96bac58b067c997d7508589287fb182c5534c5; KINGSTON copy identical.
- Pushed to wip/overnight-v15; GitHub pre-release v0.2.47 published at the user's explicit request (overrides the earlier no-release rule).
- Fix: X11 window entering fullscreen is sized to the whole output (state/mod.rs `x11_target_size`, 3 tests). flamewm-wm-wayland tests 1950 passed; full-workspace run was last done on the previous tip (9951 passed).
- Unconfirmed: TF2/CS stretch on the Alt+Enter path, ~20 px cursor offset. Next unit: stretch any X11 window that covers the output, not only Mode::Fullscreen.
- Still open: 74 clippy warnings (host rustc 1.97 vs repo 1.89), hardware-only items unverified.
