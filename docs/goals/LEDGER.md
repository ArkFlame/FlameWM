# Goal ledger

"AI" = reviewed by a second agent. "tested" = `cargo test` on the named crates. Nothing is pushed or closed until the batch check passes.

| Issue | State | Proof so far |
|---|---|---|
| #28 closed lid | branch kab/i28, in review | none yet; needs hardware |
| #29 monitor layout | branch kab/i29, in review | none yet; needs hardware |
| #30 RandR wallpaper | on main | AI, tested (desktop, wm-x11); screenshot pending |
| #31 switcher thumbnails | on main | AI, tested (wm-x11) |
| #32 #34 dock | implementing | |
| #33 titlebar double tap | on main | AI, tested (wm-x11, wm-wayland); touchpad needs reporter |
| #35 close shortcuts | on main | AI, tested (platform, explorer, wm) |
| #36 start menu | implementing | |
| #37 #38 unbounded reads | implementing | |
| #39 #40 backdrop, Expose | implementing | |
| #41 #42 damage, text cache | implementing | |
| #43 #44 lock budget, tray | on main, in review | |
| #45 desktop index | on main, in review | |
| #46 #47 #48 packaging | on main | read by orchestrator only; not packaged or run |

Lint: `drm` feature needs libseat development files, absent on this machine; clippy run with `--exclude flamewm-wm-wayland` passed at fc55cecb2 plus one doc fix.
