# diag: ewmh-fs-late never goes fullscreen (X11, flamewm)

Status: cause of the dropped root ClientMessage is proven by measurement; the code path that makes the
WM's root `SubstructureRedirect` selection lag its `_NET_SUPPORTING_WM_CHECK` claim is not pinned in source.
No crates/ file was edited. Scratch probes live in `/tmp/claude-1000/s/904513856740/scratchpad/`
(`fsprobe.c`, `amask.c`, `twatch.c`, `rwatch.c`, `matrix.sh`, frozen WM copy `flamewm.frozen`).

## Proven

1. The WM does receive root ClientMessages once it holds the root selection. A `_NET_WM_STATE ADD FULLSCREEN`
   sent to root with mask `SubstructureRedirect|SubstructureNotify` is applied (frame 1280x800,
   `_NET_WM_STATE_FULLSCREEN` set) when sent 300 ms and 1000 ms after the first MapNotify.
2. The same message sent immediately after the first MapNotify, or right after XMapWindow (before any
   MapNotify), is NOT applied. Matrix on a frozen copy of the cache binary (sha256 `4a7cadf0...`), 3 reps each:

   | send timing | fullscreen applied |
   |---|---|
   | before MapNotify (right after XMapWindow) | 0/3 |
   | immediately after first MapNotify | 0/3 |
   | 300 ms after first MapNotify | 3/3 |

3. Root selection is the gap. Reading `XGetWindowAttributes(root).all_event_masks` right after the
   claim gate passes (`xprop ... _NET_SUPPORTING_WM_CHECK | grep window`) gave `0x0` in 8 of 9 runs
   (no redirect bit). The redirect bit appears later (`0x580003` after 300 ms). A control holder that
   selects redirect shows `0x100000` and `redirect_error=10` (BadAccess) to the owner probe, so the probe is sound.
4. The probe timeline (`twatch`) shows the claim property and the redirect bit appearing within
   tens of ms of each other, in either order, across runs (redirect 32 ms / claim 34 ms, and redirect 68 ms / claim 77 ms).
   The ordering is not stable.
5. XSendEvent to root is dropped when no client has selected a matching mask on root: a CM sent into
   that gap reaches nobody, so `handle_client_message` (events.rs:865) is never entered. That matches your
   empty eprintln. It is a server delivery drop, not a filter in events.rs (`handle_event_inner` has no
   pre-filter for ClientMessage; `drain_pumped_events` in event_loop.rs:16 passes everything through).
6. Your "send before manage" hypothesis is not the cause on its own. A message delivered after the WM
   handles the window (300 ms case) is applied, and the net_wm_state branch needs `clients.contains_key`
   only; the late-send gap is at the root-selection level.

## Why the premap path works

`ewmh-fs-premap` sets `_NET_WM_STATE` as a window property before the first MapRequest; the WM reads it
at manage time (`manage.rs`), so no root message is needed. Only the root-message path depends on the
root selection being in place.

## Caveats (be explicit)

- The cache binary `/home/linsaftw/.cache/cargo-target/release/flamewm` was replaced during this
  session (mtime 14:16 -> 14:25, size 5.9 MB -> 5.29 MB). The earlier build contained `TMPDBG` prints in
  `handle_client_message` (the "TMPDBG cm ... managed=true" lines); the current binary has none. All
  matrix numbers above come from the frozen copy, taken after the replacement. Earlier numbers came from the old binary.
- I could not reproduce the code-level order of the root selection from source. `become_wm`
  (construct.rs:209) selects root before `publish_desktop_state` (publish.rs:78) in `Wm::new`, so the
  source order says the selection should land first. Measurements show it does not always. Likely culprit to
  verify: x11rb requests in `become_wm` are buffered and not flushed before the claim (the only
  `conn.flush()` in the startup path is event_loop.rs:97). Verify with a flush or a round-trip and re-run `matrix.sh`.
- `become_wm` (construct.rs:225-235) ignores non-connection errors from the root selection, so a
  failed selection would be silent. Not observed here, but it is the way the WM could run with no redirect.

## Proposed fix

A. Test harness (`scripts/fullscreen-grid-run`, lines 111-113): the gate must wait for the WM's root
   redirect selection, not only the claim property. Add a small helper `fsgrid-rootsel` (built by
   `tests/fullscreen-grid/Makefile`) that polls `XGetWindowAttributes(root).all_event_masks` for
   `SubstructureRedirectMask` with a bounded wait, then call it right after the claim gate:

   ```diff
   @@ scripts/fullscreen-grid-run
        || fail "flamewm did not claim the WM role (see $WORK/wm.log)"
   +    timeout 10s "$BIN/fsgrid-rootsel" --display "$DISPLAY_NAME" \
   +      || fail "flamewm claimed the WM role but has no root SubstructureRedirect (see $WORK/wm.log)"
   ```

B. WM (crates/flamewm-wm-x11/src/wm/event_loop.rs, after line 76): make the root selection
   synchronous before the claim is published, so the claim cannot precede the redirect:

   ```diff
   @@ crates/flamewm-wm-x11/src/wm/event_loop.rs
        become_wm(conn.as_ref(), screen)
            .map_err(|error| crate::startup_failure::startup_stage("become-wm", error))?;
   +    // Round-trip: the root SubstructureRedirect selection must reach the server before the
   +    // _NET_SUPPORTING_WM_CHECK claim (publish_desktop_state) is written.
   +    conn.get_input_focus()?.reply()?;
   ```

   This is a hypothesis for the ordering gap; verify it with `matrix.sh` (expect 3/3 at 0 ms) before merging.

C. Optional, for the late-message race itself (only if the client must send before the WM is ready):
   the WM cannot queue what it never receives, so queueing pending `_NET_WM_STATE` requests in the WM
   does not fix a root message dropped by the server. Fix ordering (B) instead.

## Next

- Re-run the matrix with fix B applied (needs a build; not done here, no cargo).
- Decide whether to add the `fsgrid-rootsel` gate (A) so `ewmh-fs-late` stops racing.
