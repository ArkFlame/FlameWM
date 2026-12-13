V21-DONE
# L270-hunt-shell-runtime

## Ownership
May edit crates/flamewm-shell/src/runtime.rs. Re-read before each edit; Edit only, never Write/delete an existing source file; never revert committed code. A called fn MUST exist: grep first.

## Mission
Defect hunt in crates/flamewm-shell/src/runtime.rs. Read the whole file first. Find THREE concrete defects (edge case, redundant per-frame work, stale state, unchecked index/arithmetic, missing error path), fix each with an Edit, cite file:line and failing input.

## Evidence

- Route: loaded `flamewm-source-first` and `flamewm-rust-systems`; read `AGENTS.md`, `docs/fusion/V21-HANDOFF.md` sections 3–12, `docs/ARCHITECTURE.md`, `.opencode/HARNESS.md`, `.opencode/ROUTES.md`, `.agents/CONTRACTS.md`, `.agents/JOBS.md`, and the complete current `crates/flamewm-shell/src/runtime.rs` plus its callers (`runtime/panels.rs`, `runtime/start_status.rs`, `runtime/lifecycle.rs`, `runtime/state.rs`, `app/dock.rs`, `app/popups.rs`, `flamewm-render-core` geometry). Workspace version read from `Cargo.toml` (0.2.48); `scripts/version` itself was not executed because it invokes `python3`.
- Defect 1, `crates/flamewm-shell/src/runtime.rs:888-899` (`retained_source_by_id`): the zero-area filter ran after `to_api_rect`, which clamps width and height to at least one, so the filter could never reject. Failing input: a retained node with `width = 0.0, height = 0.0` returned `Some(Rect { width: 1, height: 1 })`; `quick_anchor_for_output` then anchored the quick-control popup to that phantom one-pixel node instead of its fallback slot rect. The filter now runs on the raw render rect before conversion.
- Defect 2, `crates/flamewm-shell/src/runtime.rs:903-918` (`to_api_rect`): `as i32` truncates toward zero, which moves a negative origin right by up to one pixel, and the same cast on width and height drops a partially covered far edge. Failing input: a node at `x = -0.5, width = 10.5` on an output left of the primary under a fractional scale produced `x = 0, width = 10` (covering `0..10`) instead of the source span `-1..10`. The conversion now floors the near edge and ceils the far edge, keeping at least one pixel.
- Defect 3, `crates/flamewm-shell/src/runtime.rs:863-871` (`checked_size`): `u32::try_from(0)` is `Ok(0)`, so a zero extent passed through. Failing input: `checked_size(0)` returned `Ok(0)`, so `popup_config` bypassed its `unwrap_or(1)` fallback and created a zero-width X11 window (protocol `BadValue`); a zero-size panel target reached `move_resize` with the same result. Zero is now rejected like a negative size, and the popup fallback applies.
- No vendor precedent was needed: all three defects are local render-to-API conversion invariants, not window-manager policy.
- Status: landed (source changes only; nothing was compiled or tested).
- Files changed:
  - `crates/flamewm-shell/src/runtime.rs` — reject zero surface extents, filter zero-area retained nodes before clamping, and cover fractional signed rects on conversion.
  - `docs/fusion/v21-units/L270-hunt-shell-runtime.md` — record evidence and completion.
- Blockers: the source-only contract forbids build, check, test, and runtime execution; nothing blocked the edits themselves.
- Next worst problems found: `create_dock_label_surface` and `create_dock_menu_surface` do not apply the output document scale although their geometry is device-scaled by the dock caller, so labels and menus stay at 100% content on a scaled output; `create_dock_menu_surface` also still casts `u32` extents to `i32` unchecked. Both need the dock caller (`app/dock.rs`, owned by another unit) to pass the scale.
- Future acceptance observations (not tests): a quick-control popup opened from a collapsed tray node anchors to the fallback slot rect, never a one-pixel phantom; anchors on an output left of the primary land on the pixel that contains the node, including at fractional scale; a zero-size popup request yields the one-pixel minimum instead of an X protocol error.
