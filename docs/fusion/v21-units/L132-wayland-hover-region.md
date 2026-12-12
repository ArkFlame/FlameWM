V21-OPEN
# L132-wayland-hover-region

## Ownership
May edit crates/flamewm-wm-wayland/src/render/**. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Wayland shell-surface hover commits damage only for old/new rects (buffer damage not whole surface).

## Evidence

- Route: `flamewm-source-first` required by `.opencode/ROUTES.md`; `lean-code` and
  `no-adhoc-scripts` loaded. This source-only inspection did not modify Rust.
- Read `AGENTS.md`, `docs/fusion/V21-HANDOFF.md` §§3–12, `docs/ARCHITECTURE.md`, this unit,
  `.opencode/HARNESS.md`, `.opencode/ROUTES.md`, `.agents/README.md`, `.agents/CONTRACTS.md`,
  and `.agents/JOBS.md`. Workspace version was not obtained: `scripts/version` invokes Python,
  forbidden by this brief.
- `crates/flamewm-wm-wayland/src/render/mod.rs:558-576` builds elements from the surface tree;
  `:2343-2363` renders through the output damage tracker and passes its returned damage to
  `backend.submit`. `:2205-2219` documents age-gated partial repaint and safe full-repaint fallback.
  These are existing output-buffer damage paths, not evidence that a shell surface commits full
  buffer damage.
- `crates/flamewm-wm-wayland/src/render/mod.rs:2008-2020` says pointer re-focus under a stationary
  cursor requests a scene paint when the target changes; `:2347` delegates damage calculation to
  Smithay's tracker. No Wayland-native taskbar hover producer or code widening surface commit damage
  was found in the owned render path, so there is no source-confirmed root cause to repair here.
- Reference-first check: `.vendor/**` contains no files in this checkout, so no vendor precedent
  could be consulted. The comment in `crates/flamewm-wm-wayland/src/backend.rs:5-6` names
  `.vendor/smithay-master/anvil/src/main.rs`, but that reference is unavailable locally.
- Constraints honored: no git, cargo, tests, runtime actions, Python, scripts, or dependency changes.

## Status

Status: partial (no useful production code change; left `V21-OPEN`).

Files changed:
- `docs/fusion/v21-units/L132-wayland-hover-region.md` — recorded source findings, route evidence,
  blocker, and future acceptance observations.

Blockers:
- Current owned sources do not establish that shell-surface hover commits widen buffer damage.
  Editing damage behavior without a reproducer or a confirmed full-surface path risks incorrect
  damage/ghosting. The version script also cannot run under the explicit Python ban.
- No source behavior was changed; nothing was compiled or tested.

Next worst source-backed investigation:
- Trace taskbar hover producers through the XWayland shell client and Wayland surface commits, then
  determine whether the full surface damage originates in the client commit or compositor transport.
  The current render path already submits damage returned by Smithay's output tracker.

Future acceptance observations (not tests):
- On X11 and Wayland, compare hover commits for old/new taskbar regions with submitted buffer damage;
  confirm unchanged pixels outside those regions, correct alpha restoration, no stale hover ghosts,
  and full damage only after invalidation or when the backend cannot safely use partial damage.
