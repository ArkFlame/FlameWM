V21-OPEN
# L177-shell-theme-change-fanout
## Builder completion
Status: BLOCKED
Files: unit summary only; no production paths changed.
Trace: `app/settings.rs:26-89` applies the complete settings snapshot and requests projection; `:191-317` iterates panels plus popup documents and redraws active surfaces. `settings_projection/project.rs:33-50` writes accent/font/style tokens and later branches project non-color settings too. `UiDocumentAccess` (`crates/flamewm-ui-document/src/template.rs:178-296`) has setters returning only `Result`, no changed/dirty result. X11 `SurfaceController::redraw` (`crates/flamewm-render-x11/src/surface_controller/present.rs:62-84`) calls `redraw_if_dirty`; it presents and records only if painted. Thus current code already avoids duplicate actual presentation per call, but still performs snapshot-wide projection and setter calls. Safe equality skipping needs a per-surface effective-color key plus a projection split that retains non-color updates, which spans the out-of-ownership projection API; changing only app settings cannot implement it correctly.
No `.vendor` precedent used: this is a FlameWM retained-document contract question; available vendor references do not establish this renderer's dirty semantics. No production code landed. No code compiled or tested.
Blocker: color-only projection/result contract and surface dirty reporting are outside assigned paths. Do not claim repaint fanout solved.
Worst next issue: projection setter calls for equal values still traverse all theme styles on every accepted settings snapshot (`settings_projection/project.rs:33-50`); establish a typed projection result/key at the owning module.
Future acceptance: equal effective colors skip color writes; changed colors traverse retained nodes once and present at most once per affected surface; unrelated snapshot changes still project, and runtime verifies rendered pixels.

## Ownership
May edit crates/flamewm-shell/src/app/**theme*.rs, settings snapshot handling. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new ProcessRequest/enum variant or fn you call MUST exist: grep for it and add it if missing. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Theme/accent snapshot change: recolour retained nodes in one pass, repaint each surface once; skip when colours equal.

## Evidence
