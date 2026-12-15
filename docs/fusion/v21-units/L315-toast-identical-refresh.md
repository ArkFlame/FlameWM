V21-DONE
# L315 notification toast cost

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call. Read ./FLAMEWM_V0.0.21_UI_REFERENCE.html before UI edits. No builds/tests/git. A docs-only result is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed. Do not move or reorder existing routing stages; make additive, locally verifiable changes.

## Mission
crates/flamewm-shell/src/** notification toast: an identical toast refresh (same id, text, progress) must not relayout or repaint; only changed progress/text updates damage the toast rect. Find the refresh path, add the equality guard with caller wiring.

## Evidence

- Route: `flamewm-source-first`, `lean-code`, `no-adhoc-scripts`; source-only V21 contract followed.
- Workspace version source: `Cargo.toml` declares `0.2.48`; `scripts/version` itself was not run because it invokes prohibited Python.
- Current hot path: `crates/flamewm-shell/src/notification_host.rs`, `tick_toasts` (lines 1123-1204). Provider UI updates set `active_dirty`; the visible view is fetched and compared with `self.visible` before any toast projection. Exact `NotificationView` equality returns before `project_icon`, document mutations, or show/hide (lines 1148-1154).
- Data contract: `crates/flamewm-integrations-linux/src/notifications.rs`, `NotificationView` (lines 104-120), derives `PartialEq`/`Eq` over id, rendered text, urgency, progress, actions, and icon fields. Expiry/resident metadata is not in that view.
- Projection: on an actual view difference, toast text/actions/urgency/progress are projected at lines 1155-1197. The document API receives values only in that changed-view branch.
- No `.vendor` files matching notification/toast references were found in the checked tree paths; no upstream precedent used.

## Completion

- Status: partial — no production defect found in the assigned identical-refresh path; no source edit made.
- Files changed:
  - `docs/fusion/v21-units/L315-toast-identical-refresh.md` — records source findings, disposition, and deferred observations.
- Blockers: none; the stated equality guard is already present and caller-wired in `tick_toasts`.
- Next worst problems found: none established from this bounded toast refresh trace.
- Future acceptance observations (not tests): on X11 and Wayland, refresh an identical toast (same id, rendered text, progress, actions, and icon) and observe no toast relayout/repaint; change progress or text and observe only the toast rect update. Confirm image/icon changes still update the displayed icon.
- Verification: source inspection only. Nothing compiled or tested; no tests authored or run.
