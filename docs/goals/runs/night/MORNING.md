# Morning notes

Nothing on this branch has been compiled or tested. First: `cargo check --workspace`, then tests.

## What landed since 4e6c97799 (95 commits)
- **Lock and login:** a cancelled login attempt no longer applies its result; a held session lock stays with the process that took it; X11 selections are withheld while locked; the greeter maps new keys and limits which keys repeat.
- **Session start:** clearer stall names after exit; longer wait for the window manager; stuck children are killed at once and the smoke directory is removed; the appearance temp file is created exclusively.
- **Wayland and X11 window manager:** titlebars are kept out of the captures they sample; stale page flips are ignored; virtual pointer motion is clamped to the logical size; focus and take-focus are reasserted separately; popups and confirms open on the right output; blur is skipped while a window moves and recaptured once it settles; a popup is unmapped when its pointer grab is refused; DRM rebuilds after a failed reset; snapping works from the left dock band; maximize rule and layout dispatch added.
- **Shell and desktop:** VPN toggle slots that are not shown are rejected; tray refresh and expiry fixes; taskbar tray reserve sized from what is shown; shortcut chords are spelled canonically and duplicates detected; desktop confirms Empty Trash and large open batches; logout signals flush icon and note state; the shadows row is hidden on Wayland.
- **Apps:** explorer can duplicate and reopen closed tabs; remote file rename and copy are safer; archiver extracts only the outermost selected roots; clipboard transfers are bounded and their buffers cleared; assistant reports killed requests and times out transcription; task manager lists real interfaces only; Bluetooth connect and disconnect added; terminal gains hidden, blink and overline attributes; audio stream-restore rewrites are batched; weather drops a late result for another city.
- **Settings, control and platform:** settings never write on the caller's behalf; control signals are accepted only from the service's owner; a call is answered once; the equalizer rejects out-of-range values; process groups that time out are killed; interrupted child reads are retried.
- **Speed and memory:** bigger bounded text layout cache and faster line breaking; GIF frame memory bounded and PNG decoded directly; terminal scrollback buffers reused; X11 blending and uploads cheaper; API unit set built once per sample batch; wheel option lists built once.
- **Images and screenshots:** screenshot keeps the last region and gains keyboard nudge; HiDPI limits are clearer.
- **Release and housekeeping:** 0.2.85 release commit; eq-live branch merged; formatting; docs matched to code; small refactors (dead code removed, config directory resolution shared).

## Riskiest, check first
- lock/greeter: changed login-attempt and lock-state handling.
- XWayland start split (third_party smithay): the start-up path is the riskiest part and is not in this log range; BOARD lists it as running.
- Splits: moved code in wm-wayland, render-x11, settings, explorer and shell. Compile errors likely.
- Hand-edited Cargo.lock (changed in 3235e2551, 23a795592, 86bf943af): verify with cargo.
- Text cache: layout cache budget and line breaking (2cfd2d45e, 2b835fbe3); fuzz test.
- Image deps: PNG decoded directly (86bf943af); the 64 MiB PNG limit may refuse large files.
- Also: archiver (`add` gained `replace`), gpu lifetimes, dm-sessions dependency edge, chord canonicalization, render-x11 images and scroll.

## Behaviour changes
- `screenshot --full --annotate` on HiDPI Wayland now refuses with a message.
- control-dbus signal client can wait up to 5 s at startup; opener MIME query budget is 500 ms.
- Empty Trash and large open batches ask for confirmation.
- A cancelled login attempt discards its result.

## Queued
- HiDPI fallback without fractional scale: ui-wayland window.rs around lines 555-650, after its review ends.
- Window rules: wire rules.rs in, or merge the window rule formats.
- Popup blur: confirm on a live session.

## Needs a decision
Lock on sleep default (off); snapped-window blur flicker needs a live scene dump.
