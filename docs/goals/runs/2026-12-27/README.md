# Run 2026-12-27: 20 parallel workers

Status of everything below: source edits only, nothing compiled or tested. Each worker writes `<ID>.md` here when it finishes.

| ID | Area |
|----|------|
| H01 | Compositor main-thread blocking IO |
| H02 | Hang policy, restart timing, startup deadlines |
| H03 | Shell and desktop blocking IO |
| A01 | Archiver |
| A02 | Image viewer and image core |
| A03 | Screenshot |
| A04 | Lock screen |
| A05 | Finder |
| A06 | Downloads and conversion cores |
| A07 | Remote filesystem |
| A08 | Audio helper, PipeWire, equalizer |
| A09 | Clipboard |
| A10 | Tray and control plane |
| A11 | Assistant |
| A12 | Task manager and usage |
| A13 | Ribbons and space |
| A14 | XSettings and platform |
| A15 | Weather and integrations |
| A16 | Skin, layout and widget cores |
| A17 | Packaging and doctor scripts |

## Confirmed on the real machine (2026-12-27)

With the installed 0.2.78 plus the titlebar fix, and `FLAMEWM_XWAYLAND_SHARP=0`: titlebar and pointer position are correct.

## Open

- Sharp XWayland scaling misplaces clicks and the taskbar. Stays off until tested on a running session (check whether X surfaces carry a viewport destination; see `render/mod.rs` element scale).
- Freeze under memory pressure: the machine had all RAM used and swap in use by unrelated build/test jobs.
- Before the next install: build, run the gates, fix what fails.

## Status after the run

Later workers (A18-A22, H04-H06, F02, F03, S05, S06) each have their own note here. All are source edits; none compiled.

Installed: 0.2.78 plus the titlebar fix and the taskbar/desktop menu row click fix (issue 658). Menu row clicks confirmed working by the user. `/etc/environment` sets `FLAMEWM_WATCHDOG_MS=45000` and `FLAMEWM_XWAYLAND_SHARP=0`.

Next, in order:
1. Compile the whole tree, run the gates, fix failures.
2. Build and install: popup map-after-paint (flicker), repeat right-click toggle, popup state module, drag-hover workspace switch.
3. Finish: Start and quick-popup open paths in `PopupMachine`; disk worker for settings persist and launcher recents.
