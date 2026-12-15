V21-DONE
# L69-hover-rebuild-cost

## Ownership
Sole writer: crates/flamewm-render-x11/src/app/render.rs, app/render/frame.rs, app/render/damage_plan.rs, app/render/paint_region.rs and files they call for command-list build. L60 owns the Wayland side; do not touch it. Re-read before each edit.

## Why this brief exists
L59 (read docs/fusion/v21-units/L59-x11-hover-region-path.md) traced input -> hover target change -> input repaint -> redraw_if_dirty -> render.rs:335-378 and concluded "source-only blocker, no change". That is not acceptable: the user still sees taskbar hover lag. You cannot run anything, so reason from source about COST PER HOVER CHANGE and cut it.

## Mission (land code, do not stop at notes)
1. Read render.rs:335-378 and walk what one dock/taskbar hover change does: is the full command list rebuilt, is text re-shaped, are icons re-resolved, is the backdrop re-captured, does the region planner fall back to Full for any reason that a pure hover (same viewport, same backdrop, only two button rects change) triggers? List each with file:line.
2. For every per-hover cost you find that is avoidable by retaining state keyed on the unchanged inputs (command list cache keyed by scene revision, shaped text/icon retention, skip backdrop recapture when the backdrop revision is unchanged, relax a Full fallback that a hover alone trips while keeping every safety gate for alpha/clip/viewport/stale-base), IMPLEMENT it. Keep the conservative fallback for any real change. One change at a time, each with a doc comment naming the invariant it relies on.
3. Verify the trailing state: after a burst of motion the final hovered target must be presented (no drop when the planner coalesces). Fix if a path can drop it.
4. Report exact symbols changed and the per-hover work removed. If after a full trace you find no avoidable cost, say which gate you proved and name the single file:line most likely to dominate, then stop; do not invent changes.

## Handoff sections
P0 acceptance, 5 (hover), 9

## Evidence

Route evidence: loaded `lean-code`, `no-adhoc-scripts`,
`flamewm-source-first`, `flamewm-rust-systems`,
`flamewm-performance-proof`, `flamewm-x11-window-manager`, and
`flamewm-reference-mining`, matching `.opencode/ROUTES.md` lines 7–15.
Workspace version is 0.2.48, edition 2024, MSRV 1.89 from `Cargo.toml:5–8`;
`scripts/version` was read but not run because it invokes Python, which this task
forbids. No tests, runtime work, builds, Git commands, or external-reference
mining were performed.

Current trace and findings:

- `app/events/event_loop.rs:575–584,642–679` updates the hovered node and marks
  input repaint only on semantic target changes. Enter/leave also mark repaint
  (`:682–740`). `app/events/window.rs:91–106` processes queued X events before
  redraw; queued motion therefore updates the retained interaction state before
  painting, rather than issuing one paint per motion event.
- `app/render/frame.rs:101–137` consumes that repaint and calls `redraw`.
  `app/render.rs:242–283` reuses layout unless hover changes geometry or text
  measurement. `:286–294` refreshes the window backdrop through its stale/deadline
  gate; `app/window_backdrop.rs:356–398` returns immediately when the snapshot is
  not stale, so ordinary hover does not recapture it.
- `app/render.rs:319–340` rebuilds the flattened paint-command vector for each
  changed interaction. It uses `build_scrolled_paint_cached`; in
  `app/scroll.rs:512–605`, unchanged nodes reuse memoized commands, but
  `:533` still copies each visible node's commands into the whole output vector.
  `app/render.rs:341–429` diffs old/new lists, retains/recycles vector capacity,
  and stores the new commands. The span comparison also proves unchanged node
  command generations and computes changed command bounds for the planner.
  Before this change, interaction-region extraction then walked the complete old
  and new command lists a second time.
- `app/render.rs:350–378` attempts region planning for interaction-only changes.
  `app/damage_plan.rs:545–650` permits `Skip` for identical commands and
  otherwise returns `Full` when viewport, backdrop, clip, latch, base, command
  eligibility or other safety gates fail; region painting remains constrained
  by alpha/backdrop and command coverage proofs. `app/render.rs:447–506` submits
  local `Regions` through `paint_regions`, otherwise paints the full surface.
  `app/render/paint_region.rs:77–129,133–232` validates before touching the
  backbuffer, clips/paints/copies only planned regions, and errors into a full
  repaint if dispatch fails.
- Trailing input is retained: `app/events/window.rs:75–107` services queued
  events and only redraws after the X queue drains; `redraw_if_dirty` paints the
  latest interaction. No source evidence found that the final stopped-pointer
  target is dropped by planner coalescing.
- Existing `PaintNodeCache` already reuses per-node command output. `app/render.rs`
  now extracts exact interaction damage from only spans whose
  generation changed, reusing the same span-boundary proof used by the planner.
  If span comparison cannot prove the structure, the previous full-list diff
  fallback remains. Per-span unsupported/structural changes still return `None`
  and retain the conservative Full fallback. This removes the redundant
  interaction-only complete command-list walk; it does not remove rebuilding
  and copying the flattened command vector (`app/scroll.rs:533`) or the planner's
  separate full-list comparison.
- Reference-first check: `.vendor/plasma-desktop` is present, but no upstream
  mechanism was needed to assess the existing source cache; no reference
  revision or license is claimed.

Status: partial (source optimization landed; compilation and behavior remain
unverified).

Files changed:
- `crates/flamewm-render-x11/src/app/render.rs` — derives exact hover damage
  from changed retained node spans instead of diffing the full command list a
  second time.
- `docs/fusion/v21-units/L69-hover-rebuild-cost.md` — records source evidence,
  route evidence, landed optimization, residual cost, and future acceptance.

Blockers: source-only rules prohibit build, test, and runtime verification;
actual taskbar scene fallback and transport cost remain unknown. No region
safety gates were relaxed.

Next worst problems found: per-hover full visible-command-list assembly/copy
(`app/scroll.rs:533`) and the planner's full-list comparison remain O(visible
paint commands); actual Full-vs-Region plan and transport cost for the reported
taskbar scene remain unknown.

Future acceptance observations (not tests): compile and compare interaction
damage from changed-span extraction against the full-list implementation for
same-node hover, cross-node hover, identical commands, image spans, and
unsupported clip changes; verify planner fallback behavior. Capture actual
plan/counters and X11 upload/copy areas during rapid taskbar hover on XWayland
and Wayland; prove alpha, text, backdrop, cursor and retained-base equivalence
before widening region eligibility; verify the last target after a stopped
motion burst. Measure command assembly and planner comparison costs separately.
