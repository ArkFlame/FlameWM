/goal FlameWM 0.2.3: finish the items below, verify each in a read frame or test (say plainly what is unverified), then commit all, push, release v0.2.3 on GitHub and copy the .deb to /run/media/linsaftw/KINGSTON/ with sha256.
Rules: no python/sleep polling; CARGO_BUILD_JOBS=2 RUST_TEST_THREADS=2; cargo fmt; new executables in packaging/source-manifest.txt; never weaken tests; do not commit docs/FLAMEWM-CLAUDE-GOAL (1).md or docs/FLAMEWM_DETAILS_DBUS.txt; trailer Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>.
FIRST: tree has uncommitted work from many agents; make it compile, run cargo test --workspace --offline --no-fail-fast and cargo test -p flamewm-wm-wayland --features drm --bin flamewm-wayland, fix failures, re-pin render-compiler goldens only if truly changed.

DONE IN CODE (verify live): accent red, ARK bubble wrap, fullscreen respects taskbar, top-edge resize, battery sysfs, start menu/widget scroll, motion batching, shell priority, Firefox CSD, X11 popup backdrop, menu stacking above windows (frames ok), floating taskbar strip on X11 (frame ok), explorer permission popup, lock badge, path bar, terminal drop paste, XDND freeze guards, braille/Powerline glyphs.

REMAINING
1. Desktop: Move/Copy/Cancel dialog on file drop (action now propagated), off-thread, permission popup; clicking empty wallpaper deselects entries; migrate entry menu, convert wheel, sticky menu, widget panels to popup windows (frame each); find stray widget gallery at start and red rectangle.
2. Taskbar: drag-hover 1 s activates entry (X11 plumbing, Wayland forwarding, Xvfb check); Wayland clip of dock strip plus pointer hit; context menu: no always-hovered Activate, remove Activate, pin/unpin with real pin icons above Close.
3. Popups: read frames for shell popup, Firefox download panel, weather popup (X11 and Wayland xdg_popup).
4. Fullscreen games (Jedi Academy): mouse capped, wrong click position, content not scaled; check pointer constraints, relative pointer, XWayland fullscreen size/scale mapping, X11 grabs; compare KWin.
5. Terminal: Xft per-character fallback, frames of braille, Powerline, progress bar, icons, emoji; drop hover feedback.
6. Idle CPU on Bay Trail: per-process CPU composition, no frame callbacks to occluded windows, damage-limited repaint, node-level timers/hover, event-driven battery, tests, docs/perf.
7. AI usage widget hidden when unconfigured; white ChatGPT logo instead of cog.
8. Packaging: systemd user unit for CPUWeight/IOWeight/Slice (decide for deb and arch); run tools/architecture_guard.py; narrow ARCHITECTURE_EXCEPTIONS.toml entries only if needed.
9. Session log shows DRM stage abort exit 134 (panic=abort): find the panic and fix.
10. Unverified live: Firefox snap titlebar, Bay Trail battery, ARK-drag freeze, X11 top-edge resize, ghost folders cause (unowned folders: not reproducible).

RELEASE
Cargo.toml version 0.2.3, prepend CHANGELOG, commit, push (guard must pass), CARGO_BUILD_JOBS=2 scripts/build-deb, copy .target/dist/flamewm_0.2.3_amd64.deb to /run/media/linsaftw/KINGSTON/, tag v0.2.3, push tag, gh release create with the .deb and notes listing verified and unverified items.
