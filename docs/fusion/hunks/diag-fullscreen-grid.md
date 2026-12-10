# diag: fullscreen-grid wayland / xwayland failures

Status: diagnosis only. No source under crates/ or tests/ was edited. Fresh binaries used:
`/home/linsaftw/.cache/cargo-target/release/flamewm` (14:16) and `.../flamewm-wayland` (13:59).

## Evidence (work dirs kept under /tmp/fsgrid.*)

| run | presses | result | evidence |
| --- | --- | --- | --- |
| wayland windowed 800x600 | 0 / 13 | FAIL, no `wl_pointer.enter` ever | /tmp/fsgrid.ANAi7L/flamewm-wayland.log, /tmp/fsgrid.L0YYGg/client.jsonl |
| wayland windowed --size 640x420 | 0 / 13 | FAIL | /tmp/fsgrid.rXcTgz/client.jsonl |
| wayland fullscreen (1350x641) | 0 / 13 | FAIL | /tmp/fsgrid.4jS3Uv/client.jsonl |
| xwayland windowed | 10 / 13 | root-local offset [60,91] for all 10 | /tmp/fsgrid.ctkRzI/client.jsonl |
| xwayland or-1024x768 | 11 / 13 | offset [0,0] for all 11 | /tmp/fsgrid.2ScwJM/client.jsonl |
| xwayland ewmh-fs-premap | 10 / 13 | offset [0,0] but local = root * 800/1350 (x), root * 600/641 (y) | /tmp/fsgrid.1VmyBf/client.jsonl |

Screenshot of the native windowed frame (compositor dump, 1350x641): `/tmp/claude-1000/s/904513856740/scratchpad/dump-wayland-windowed.png`.
It shows the 800x600 client drawn at about (60,91) with the target grid visible, so (400,300) is inside it.

## Native Wayland: compositor bug, not the harness

1. Harness delivers input. Probe `/tmp/claude-1000/s/904513856740/scratchpad/ptrprobe.c` (XTEST motion, then XQueryPointer):
   (400,300) and (200,200) both report child `0x200002` ("FlameWM Wayland (nested)", 1350x641+0+0).
2. XWayland clients receive presses through the same winit to pointer path, so winit motion reaches the compositor.
3. Native client sees `wl_seat.capabilities(7)`, `get_pointer`, then no `wl_pointer.enter`, no motion, no button.
   `wl_surface.enter(output)` and `xdg_toplevel.configure` do arrive.
4. Dead end in this path: `pointer_target` (crates/flamewm-wm-wayland/src/input/pointer.rs:1070) for `SceneItem::Managed`
   needs `window_wl_surface(id)` (state/mod.rs:1090), `on_client_area`, `client_origin`, and `tree_focus_at` to return Some.
   For XWayland the same branch succeeds, so the failing step is specific to native toplevels: either `cached_managed_hit`
   does not classify the native window as `Client`, or `tree_focus_at` returns None for the native surface.
   Not proven yet: needs one trace line.

Proposed diagnostic (not applied; API names must be checked against the file before use). Add an env-gated
`eprintln!` in `pointer_target`, inside the `SceneItem::Managed(id)` branch (pointer.rs ~line 1152), logging
`(id, hit, window_wl_surface(id).is_some(), on_client_area(id, loc), tree_focus_at(&surface, client, origin).is_some())`
for every motion, gated by `FLAMEWM_POINTER_TRACE`. Then run
`FLAMEWM_POINTER_TRACE=1 bash scripts/fullscreen-grid-run wayland windowed --keep` and read which predicate is false for the native window.

## XWayland windowed: 60,91 offset is the harness origin, not the pointer mapping

- The X11 client asks for (100,100). It is placed by the compositor at about (60,91) (inferred from the frame and the press offsets; confirm with `xwininfo -id` on the client xid).
- `fsgrid-inject` takes origin from the largest viewable child of the root, which is the nested host window at (0,0), not the client window. So expected local = root, got local = root - (60,91).
- Result: center expected 400,300 got 340,209. Grid points inside the client also match root minus (60,91) exactly.
- The 3 "missing" presses are corners at root (2,2), (797,2), (2,597). They lie outside the placed client window, so no press is delivered. The injector still waits for an echo, and the shift then assigns every later press to the wrong point (corner_tl reports the corner_br press).

Proposed harness diff (tests/fullscreen-grid):
- fsgrid-x11.c: add the window's root origin to the `ready` line:
  `XTranslateCoordinates(dpy, win, root, 0, 0, &rx, &ry, &child)` and emit `,\"root_x\":%d,\"root_y\":%d`.
- fsgrid-inject.c `wait_settled_ready` / `read_last_ready`: parse `root_x` and `root_y` into `struct ready_line`; when present, use them as origin instead of `XTranslateCoordinates` on the host window (line 259).
- fsgrid-inject.c: place corners inside the client rect (inset from the client, not the host window).

## XWayland or-1024x768: correct mapping, harness misses two points

- Origin (0,0), every delivered press has local = root. Center (512,384) and corners (2,2), (1020,2) are correct.
- corner_bl (2,765) and corner_br (1021,765) are below the nested host window (1350x641), so they never reach the client. Same root cause as above: test points outside the host window.

## XWayland ewmh-fs-premap: stretch, not an offset

- The client is 800x600 but fullscreen on the 1350x641 output. Delivered presses satisfy local = root * (800/1350, 600/641). Example: root (400,300) becomes local (237,280); corner_br (797,597) becomes (472,558).
- This matches the fullscreen stretch in pointer.rs client_mapping, so the compositor is consistent with its own rendering.
- The injector expects 1:1 (no stretch), so the harness is wrong for stretch unless the test declares the expected scaling.
- The 3 missing presses are corners at 2 px from the edge (root (2,2), (797,2), (2,597)). Not explained yet; check the letterbox / contains_global edge handling for stretched fullscreen.

## Next units
1. Add the PTRTRACE diagnostic above and identify which predicate fails for native toplevels (the single biggest blocker: native pointer focus is 0%).
2. Fix the harness origin (ready root_x/root_y) and move corners inside the client rect; expected: xwayland windowed 13/13, or-1024x768 11/11 inside host.
3. Decide whether ewmh-fs-premap must be 1:1 or stretched, then encode it in the expected coordinates.
