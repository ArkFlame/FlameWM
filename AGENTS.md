# FlameWM Agent Governance

Before substantive work, read the workspace version (`scripts/version`, from `Cargo.toml`), `.opencode/HARNESS.md`, and
`.opencode/ROUTES.md`; load routed skills and record route evidence. Read
`.agents/README.md`, `.agents/CONTRACTS.md`, and `.agents/JOBS.md` for assigned
work.

Current source and runtime evidence outrank documentation, plans, and reference
material. Read `docs/ARCHITECTURE.md` before product-structure changes. One
owner exists per mechanism: product code uses typed facades; `flamewm-reactor`
owns native event sources; UI never becomes WM authority. `.vendor/**` is
read-only reference, never dependency or runtime input. Exceptions are explicit
path entries in `docs/ARCHITECTURE_EXCEPTIONS.toml`; no wildcards.

Keep changes assigned and preserve unrelated work. Runtime, build, and release
claims require fresh executed evidence; static inspection is not proof.

## Debian dependency gate

Before adding or changing any Debian runtime/build dependency or its version
constraints: query `apt-intel` (when available) against every supported Ubuntu
and Debian release and architecture, then confirm with native APT resolution in
an isolated target-release environment. A `policykit-1`-style transitional name
is not proof that a binary exists: check exact binary availability, virtual
`Provides`, source-only results and the solver before pinning a Depends. Treat
`unknown`, incomplete metadata or a failed solver as a FAILED verification gate,
never as a reason to guess or loosen security. Keep the dependency matrix test
(`scripts/check-package-matrix`) runnable without OpenCode.

## Reference-first rule (`.vendor`)

When in doubt about how to implement something, check how KDE Plasma and other
vendors do it, in `.vendor/**` first. If the relevant upstream is not there
(e.g. a kwallet question and you need to confirm a fix against its source),
clone that repository into `.vendor/` (shallow: `git clone --depth 1`). Cloning
repositories useful to completing this project is allowed. `.vendor/**` stays
git-ignored, read-only reference, never a dependency or runtime input. Record
the precedent (path + choice) in the commit message or docs.

Commit and push every verified slice automatically; do not leave work uncommitted.

## Scripts and tooling (user order, permanent, all agents and subagents)

Never run `python`, `python3`, `ctx_execute`, `/tmp/ctx-exec-*` scripts, or `sleep` polling loops: they overload the machine. Use `rg`, `fd`, `sed`, `jq` and the Edit tool. For Rust checks use `scripts/check-changed` (changed packages and their reverse dependencies only), not full-workspace `cargo test` or `scripts/lint`; CI runs the full gate. Anything repeated twice becomes a documented bash or Rust script in `./scripts/` that every agent reuses (`scripts/perf-loop status|wait|sync|check|built` already exists; read `ls scripts/` first). Details: `.agents/skills/no-adhoc-scripts/SKILL.md`, `.agents/NO-ADHOC-SCRIPTS.md`.

## Performance tests (user order, permanent)

Perf tests are SMALL and SCOPED: one component, one second of simulated usage, never whole-system CPU. The output is a composition (what share of the sample each subsystem uses in normal use), not an absolute CPU number. Fix the largest share first, then re-rank. Details: `.agents/skills/scoped-perf-tests/SKILL.md`.

## Issue loop methodology (scout, file, fix)

Goal-driven issue work follows `docs/goals/GOAL-TEMPLATE.md` (reusable on other projects). In short:

- Orchestrator picks the work, keeps the fleet full, and is the only one that builds or tests, in batches.
- Scouts read real source and file one issue per confirmed finding (file:line, root cause, fixes, severity, model). Security findings are never filed publicly.
- One issue and one file owner per coder, each in its own worktree; coders do not build.
- A different agent reviews every diff as compiler and tester before it merges.
- After the batch check passes: push, check CI, then close with cause, fix and what was actually run. UI fixes wait for a screenshot.

## Never stall a landing (owner order, permanent)

- Fetch and check `main` and open PRs before writing a fix; another machine may have landed it. The landed fix wins.
- When the owner says merge: merge, push and close in one turn. Do not start local builds, test suites or extra passes first; CI checks `main`. Report what was not run.
- Never hold the session on a long foreground or repeated full-suite run. Test at most once per batch, and only when not told to skip it.
- Time-box root-cause hunts. If the cause is unproven, land the best fix, say so on the issue and close it.

## Fix log: issue batch #489-#499

Built, linted, tested and checked by screenshot at 100% on X11 (`flamewm-wm-wayland` excluded). 125% is checked only for #491 and #493: Xvfb rejects the RandR zoom.

- #489: capture the current scene behind a popup before mapping it; recapture only on open and reversal.
- #490: a maximized window dropped on the top target stays maximized, keeping restore geometry and fullscreen.
- #491: round popup device size outward so the right outline is not cut.
- #492: the Wi-Fi list fills the popup and scrolls to the last network.
- #493: the open AI Usage popup resizes on live refresh, capped to its output; Close button removed.
- #494: Bluetooth popup matches the Wi-Fi list, with device icons; every row slot must declare every glyph node or the popup refuses to open.
- #495: interface font defaults to Liberation Sans; `fonts-liberation` added to Recommends.
- #496: weather popup fits, forecast icons tinted, attribution is a button in Settings.
- #497: global AI Usage master switch; stale results and startup I/O gated when off.
- #498: installed-fonts rescan uses a refresh icon.
- #499: ARK AI window sizes to the work area with a centred, responsive conversation column.

Lessons:

- The layout engine has no `text-align` or `flex-shrink`; the build scripts panic on them.
- Staged Settings icons live under `assets/breeze/`, not `assets/web/breeze/`.
- A new executable in `scripts/` must be listed in `packaging/source-manifest.txt`, or `scripts/build-deb` stops.
- Run `cargo clippy` by itself (seconds when warm); chaining the test suite after it is what takes minutes.

## Build lock and clippy

To list lint errors run `scripts/clippy-report` (check-only, all cores, every broken crate in one pass,
persistent target). Never run `cargo clippy --fix` on the workspace: it fixes crates one at a time and
rechecks every target, leaving all but one core idle.

Never run builds, tests, or clippy in parallel. Workers never build; the orchestrator serializes
all Cargo work. Cargo scripts acquire the machine-wide lock through `scripts/lib/cargo-lock.sh`
(`/tmp/opencode/flamewm-cargo.lock`) and print `waiting for build lock` while queued. Full-workspace
clippy is slow: the recorded cold workspace build took 16m04s including lock wait, and the timing
report's slowest units included `syn` at 156.5s and `flamewm-wm-wayland` at 62.8s. Shared target
directories plus concurrent workers caused lock contention; the timings were not clean enough to
attribute the full duration to compilation alone. Only `ld.bfd` was installed, so a faster linker
was unavailable. Keep clippy out of the default inner loop; run it once at the end via `scripts/lint`
or explicitly with `scripts/check-changed --clippy`, under the shared lock.

## Display scaling and blur (user order, permanent, all agents and subagents)

The user must never see an upscaled (blurry) screen. Full history: `docs/XWAYLAND-SCALING.md`.

Do:
- Run XWayland at the **largest** live output scale (`xwayland_client_scale_for` = `Scale::largest`).
- X-coordinate sizing uses the shared X coordinate scale (`_FLAMEWM_DEVICE_SCALE`, the largest output
  scale; `panel_coordinate_scale_percent`, `shell_scale` via `runtime::x_px_scale_percent` / `runtime::output_x_scale_percent`), never one
  output's own `shell_scale_percent`. Per-output scale only drives compositor rendering. A 100% output
  in a mixed setup has 1.25 X px per logical px: its taskbar is 44 logical = 55 X px, like the 125% one.
- Fix wrong size, offset or menu position on one screen in the client or geometry conversion
  (`_FLAMEWM_DEVICE_SCALE`, logical px, live rescale), never by changing the XWayland scale policy.
- Verify every scaling change with `scripts/check-mixed-scale` (both scenarios) AND look for
  sharpness: a nested geometry PASS says nothing about blur.
- State any visual-quality cost to the user and get approval BEFORE shipping it.

Do not:
- Never run XWayland below the largest output scale (no 1.0 "for mixed scales", no default
  `FLAMEWM_XWAYLAND_SHARP=0`). Shipped in 0.2.92-0.2.95: the whole 125% screen was blurry.
- Never call an upscale "slightly soft" or trade sharpness for another bug fix.
