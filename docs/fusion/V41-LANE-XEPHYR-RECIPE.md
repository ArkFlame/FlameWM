# V41 lane report: Xephyr repro recipe (read-only lane mxuiznbp-44630b)

## Summary

I read the harness sources and produced the recipe. No files were edited and no command was run: this workspace exposes no shell tool, `git`/`cargo` are forbidden by the brief, and the brief itself sa

---

## 1. Verified facts the recipe rests on

| Fact | Evidence |
|---|---|
| WM binary is `flamewm`, built by crate `flamewm-wm` | `crates/flamewm-wm/Cargo.toml:32-34` (`[[bin]] name = "flamewm"`, `path = "src/bin/flamewm.rs"`); `autobins = false` at `:4` |
| `flamewm-wm-x11` is a **library only** — no binary, so "the wm-x11 Cargo.toml binary" does not exist | `crates/flamewm-wm-x11/Cargo.toml:1-35` (no `[[bin]]`) |
| Binary path is `$TARGET_DIR/release/flamewm`, `TARGET_DIR` defaulting to `.target` | `scripts/x11-resize-check:7-9`, launched at `:57-58`; `scripts/xephyr:112` |
| `scripts/flamewm-startx` never names the WM binary — it execs the session **wrapper** via `startx` | `scripts/flamewm-startx:10-15` (wrapper candidates), `:29-32`, `:37` (`exec startx "$WRAPPER"`) |
| `flamewm` takes **no CLI flags**; only `HOME` and `XDG_STATE_HOME` for its session log | `crates/flamewm-wm/src/bin/flamewm.rs:7-21` |
| Behaviour knobs are env-only: `FLAMEWM_DEBUG`, `FLAMEWM_DEBUG_DIR`, `FLAMEWM_TITLE_DOUBLE_CLICK` | `scripts/x11-resize-check:57`; `crates/flamewm-wm-x11/src/frame/title_action.rs:2-3,29-34` |
| Xephyr launch line to copy | `scripts/xephyr:649`: `Xephyr "$nested" -screen "$SCREEN" -dpi 96 -ac -br -noreset -nolisten tcp -extension GLX -dumb -sw-cursor` |
| Free-display scan `:97..:119` via `xdpyinfo`, host `DISPLAY` mandatory | `scripts/xephyr:165-176`, `:78` |
| Private D-Bus via re-exec under `dbus-run-session` | `scripts/xephyr:47-59` |
| Nested client env (`GDK_BACKEND=x11`, `GTK_USE_PORTAL=0`, `GDK_DEBUG=…no-portals`, `LIBGL_ALWAYS_SOFTWARE=1`) | `scripts/xephyr:577-583`, `:558-572` |
| WM readiness gate is `_NET_SUPPORTING_WM_CHECK` on the root | `scripts/xephyr:672-683` |
| Canary command surface | `crates/flamewm-x11-canary/src/cli.rs:29-59`; dispatch `src/main.rs:52-78` |
| `click`, `motion`, `click-at` use **SendEvent** (synthetic), not XTEST | `src/commands/probe.rs:100-121`, `:183-218` → `src/canary.rs:230-274` (`send_event` at `:267-268`) |
| `click-at` coordinates are **client-relative and bounds-checked**, so they cannot address FlameWM's own title strip | `src/commands/probe.rs:206-211`, `src/canary.rs:238-258` |
| `root-shot` is a **numeric pixel census** (`CANARY_SAMPLE … mean=#rrggbb` / JSON), never a PNG | `src/commands/probe.rs:173-181`, `src/output.rs:28-44` |
| Real XTEST primitives (motion / press / release / lerp drag) | `src/scenarios/mod.rs:69-109` |
| T06 real drag = title-strip press → 8-step lerp (+64,+48) → release, with post-release stability sampling | `src/scenarios/window_interaction.rs:74-144`, point math `:126-134`, verdict `:170-208` |
| `j07` dispatcher maps `--scenario move` → T06 and exposes `xtest-self-check` | `src/scenarios/mod.rs:220-243`, `:224-235` |
| T06 requires a **Flame frame** around the client | `src/scenarios/window_interaction.rs:37-48`, `:53-60` |
| T06 requires `_NET_WORKAREA`; the WM publishes it itself | `src/scenarios/interaction_regressions.rs:840-856`; `window_interaction.rs:80-85`; `crates/flamewm-wm-x11/src/wm/publish.rs:5`, `wm/outputs
| A GTK3 client publishing nonzero `_GTK_FRAME_EXTENTS` gets **no Flame frame** (client-side decorations) | `crates/flamewm-wm-x11/src/decoration/policy.rs:8-9`, `:169-187`; call site `crates/flamewm-
| Title double-click = 500 ms window, 4 px slop, toggles maximize (default) | `crates/flamewm-wm-x11/src/frame/controller.rs:128-129`; `frame/controller/reducer.rs:290-317`; `frame/title_action.rs:7-1
| PNG capture convention is ImageMagick `import -window root` | `scripts/harness: explicit_shell.rs:169-178`; `scripts/xephyr:790-799`; `scripts/fullscreen-frames:135` |
| Root-coordinate XTEST helper with `drag` and `click` (real server timestamps) | `scripts/perf/xinject_drag.c:10-16` (usage), `:113-120` (click), `:132-149` (drag); build `scripts/perf/build-input-he
| xdotool is deliberately not used | `scripts/fullscreen-frames:25` |

**Hard limitation the recipe must respect:** the canary has **no double-click command and no standalone press-move-release command**. A crate-wide search for `double|click_count|dblclick` returns no m

---

## 2. The recipe (copy-paste as `scripts/v41-xephyr-repro.sh`, run from a host X11/Xwayland session)

```bash
#!/usr/bin/env bash
# Isolated Xephyr reproduction: FlameWM WM + remmina + a GTK3 headerbar fixture.
set -Eeuo pipefail
ROOT=/run/media/linsaftw/SDD/GitHub/ArkFlame/flamewm-webrender
TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/.target}"; [[ "$TARGET_DIR" == /* ]] || TARGET_DIR="$ROOT/$TARGET_DIR"
WM_BIN="$TARGET_DIR/release/flamewm"
CANARY="$TARGET_DIR/release/flamewm-x11-canary"
XINJECT="${V41_XINJECT_BIN:-$ROOT/scripts/perf/.build/xinject_drag}"
REMMINA=/usr/bin/remmina
SCREEN="${V41_SCREEN:-1350x641}"

# --- 0. private session bus (pattern: scripts/xephyr:47-59) ---
if [[ "${V41_INNER:-}" != 1 ]]; then
  command -v dbus-run-session >/dev/null || { echo "MISSING: dbus-run-session"; exit 2; }
  export V41_INNER=1; exec dbus-run-session -- "$0" "$@"
fi

# --- 1. host credentials must be captured BEFORE HOME is overridden ---
HOST_DISPLAY="${DISPLAY:?run from a host X11/Xwayland session}"
HOST_AUTH="${XAUTHORITY:-${HOME}/.Xauthority}"

# --- 2. preflight ---
miss=0
for t in Xephyr xdpyinfo xprop xwininfo dbus-run-session cc; do
  command -v "$t" >/dev/null || { echo "MISSING tool: $t"; miss=1; }
done
for b in "$WM_BIN" "$CANARY" "$XINJECT" "$REMMINA"; do
  [[ -x "$b" ]] || { echo "MISSING binary: $b"; miss=1; }
done
(( miss == 0 )) || exit 2
GTK_DEV=0; pkg-config --exists gtk+-3.0 && GTK_DEV=1 || echo "MISSING pkg-config module gtk+-3.0 (fixture skipped; remmina still covers the GTK3 path)"
HAVE_IMPORT=0; command -v import >/dev/null && HAVE_IMPORT=1 || echo "MISSING tool: import (ImageMagick) - PNG captures skipped, root-shot numbers only"

# --- 3. private HOME / XDG / runtime / xauth (pattern: scripts/x11-resize-check:5-8) ---
R="$TARGET_DIR/v41-xephyr/$(date -u +%Y%m%dT%H%M%SZ)-$$"
mkdir -p "$R"/{home,run,debug,shots,logs,fixture}
export HOME="$R/home" XDG_CONFIG_HOME="$R/home/.config" XDG_CACHE_HOME="$R/home/.cache" \
       XDG_DATA_HOME="$R/home/.local/share" XDG_STATE_HOME="$R/home/.local/state" \
       XDG_RUNTIME_DIR="$R/run" FLAMEWM_CONFIG_DIR="$R/home/.config/flamewm"
mkdir -p "$XDG_CONFIG_HOME" "$XDG_DATA_HOME" "$XDG_STATE_HOME"; chmod 700 "$XDG_RUNTIME_DIR"
: >"$R/xauth-nested"; chmod 600 "$R/xauth-nested"

# --- 4. free display, then Xephyr (needs host DISPLAY + host XAUTHORITY for its own window) ---
NESTED=''
for n in $(seq 97 119); do
  DISPLAY=":$n" XAUTHORITY="$HOST_AUTH" xdpyinfo >/dev/null 2>&1 || { NESTED=":$n"; break; }
done
[[ -n "$NESTED" ]] || { echo 'no free display in :97..:119'; exit 1; }
Xephyr "$NESTED" -screen "$SCREEN" -dpi 96 -ac -br -noreset -nolisten tcp \
       -extension GLX -dumb -sw-cursor >"$R/logs/xephyr.log" 2>&1 &
XEPHYR_PID=$!

# --- 5. nested client env: private XAUTHORITY (Xephyr runs -ac, so no cookie is needed) ---
export DISPLAY="$NESTED" XAUTHORITY="$R/xauth-nested"
unset WAYLAND_DISPLAY WAYLAND_SOCKET
export GDK_BACKEND=x11 GTK_USE_PORTAL=0 GDK_DEBUG=no-portals \
       QT_QPA_PLATFORM=xcb LIBGL_ALWAYS_SOFTWARE=1

trap 'set +e; for p in "${FIXTURE_PID:-}" "${REMMINA_PID:-}" "${WM_PID:-}" "${XEPHYR_PID:-}"; do [[ -n "$p" ]] && kill "$p" 2>/dev/null; done; wait 2>/dev/null' EXIT

timeout 10s bash -c 'until DISPLAY="$1" xdpyinfo >/dev/null 2>&1; do :; done' _ "$NESTED" \
  || { echo "Xephyr $NESTED never accepted clients"; tail -20 "$R/logs/xephyr.log"; exit 1; }

# --- 6. prove XTEST exists inside Xephyr before trusting any drag (scenarios/mod.rs:113-180) ---
"$CANARY" j07 --scenario xtest-self-check | tee "$R/logs/xtest-self-check.txt"

# --- 7. FlameWM WM: no flags, only env (crates/flamewm-wm/src/bin/flamewm.rs:7-21) ---
FLAMEWM_DEBUG=1 FLAMEWM_DEBUG_DIR="$R/debug" "$WM_BIN" >"$R/logs/wm.log" 2>&1 &
WM_PID=$!
timeout 15s bash -c 'until DISPLAY="$1" xprop -root _NET_SUPPORTING_WM_CHECK 2>/dev/null | grep -q "#"; do :; done' _ "$NESTED" \
  || { echo "WM never published _NET_SUPPORTING_WM_CHECK"; tail -20 "$R/logs/wm.log"; exit 1; }
xprop -root _NET_SUPPORTING_WM_CHECK _NET_CURRENT_DESKTOP _NET_WORKAREA _NET_CLIENT_LIST | tee "$R/logs/wm-root.xprop"

# --- 8. clients ---
if (( GTK_DEV )); then
  cat >"$R/fixture/flamewm-gtk3-headerbar.c" <<'C'
#include <gtk/gtk.h>

/* Minimal fixture: a FlameWM-decorated window whose first content row is a
   GtkHeaderBar. The headerbar is packed as a normal child, never installed with
   gtk_window_set_titlebar(): a CSD headerbar makes GTK publish
   _GTK_FRAME_EXTENTS, and FlameWM then draws no frame at all
   (crates/flamewm-wm-x11/src/decoration/policy.rs:8-9,169-187), which removes
   the title strip this recipe drags. */
int main(int argc, char **argv) {
    gtk_init(&argc, &argv);
    GtkWidget *win = gtk_window_new(GTK_WINDOW_TOPLEVEL);
    gtk_window_set_title(GTK_WINDOW(win), "FlameWM-GTK3-Headerbar");
    gtk_window_set_default_size(GTK_WINDOW(win), 520, 300);
    g_signal_connect(win, "destroy", G_CALLBACK(gtk_main_quit), NULL);

    GtkWidget *box = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0);
    gtk_container_add(GTK_CONTAINER(win), box);

    GtkWidget *bar = gtk_header_bar_new();
    gtk_header_bar_set_show_close_button(GTK_HEADER_BAR(bar), FALSE);
    gtk_header_bar_set_title(GTK_HEADER_BAR(bar), "GTK3 headerbar fixture");
    gtk_header_bar_set_subtitle(GTK_HEADER_BAR(bar), "drag / double-click target");
    gtk_box_pack_start(GTK_BOX(box), bar, FALSE, FALSE, 0);

    gtk_box_pack_start(GTK_BOX(box), gtk_label_new("client body"), TRUE, TRUE, 0);
    gtk_widget_show_all(win);
    gtk_main();
    return 0;
}
C
  cc -O2 -Wall -Wextra -o "$R/fixture/flamewm-gtk3-headerbar" \
     "$R/fixture/flamewm-gtk3-headerbar.c" $(pkg-config --cflags --libs gtk+-3.0)
  GTK_CSD=0 "$R/fixture/flamewm-gtk3-headerbar" >"$R/logs/fixture.log" 2>&1 &
  FIXTURE_PID=$!
fi
GDK_BACKEND=x11 GTK_CSD=0 "$REMMINA" >"$R/logs/remmina.log" 2>&1 &
REMMINA_PID=$!

# --- 9. bounded readiness: no sleep polling (pattern: scripts/x11-resize-check:53,67) ---
wait_name(){ timeout 25s bash -c 'until DISPLAY="$1" "$2" list --name "$3" 2>/dev/null | grep -q "^win "; do :; done' _ "$NESTED" "$CANARY" "$1" \
  || { echo "window '$1' never mapped"; exit 1; }; }
wait_name remmina
(( GTK_DEV )) && wait_name FlameWM-GTK3-Headerbar

field(){ "$CANARY" list --name "$1" | awk -v k="$2" '/^win /{for(i=2;i<=NF;i++){split($i,a,"="); if(a[1]==k){print a[2]; exit}}}'; }
CLIENT=$(field remmina id); FRAME=$(field remmina parent)
echo "remmina client=$CLIENT frame=$FRAME"
xprop -id "$(printf '0x%x' "$CLIENT")" WM_NAME WM_CLASS WM_STATE _NET_WM_STATE \
      _GTK_FRAME_EXTENTS _MOTIF_WM_HINTS | tee "$R/logs/remmina-pre.xprop"

geo(){ printf -v hex '0x%x' "$1"
  xwininfo -id "$hex" | awk -F': *' '
    /Absolute upper-left X/{x=$2} /Absolute upper-left Y/{y=$2}
    /^[[:space:]]*Width:/{w=$2} /^[[:space:]]*Height:/{h=$2} END{print x, y, w, h}'; }
read -r FX FY FW FH < <(geo "$FRAME"); echo "frame abs=${FW}x${FH}+${FX}+${FY}"
# FlameWM title strip: y in [6,37), x in [6, width-6-114) -> centre (window_interaction.rs:77-79,126-134)
PX=$(( FX + (FW - 114) / 2 )); PY=$(( FY + 18 ))
echo "title press point=$PX,$PY"

cap(){ local t="$R/shots/$1"
  "$CANARY" root-shot --json      >"$t.root-shot.json"        2>&1 || true
  "$CANARY" stacking --json       >"$t.stacking.json"         2>&1 || true
  "$CANARY" geometry --name remmina --json >"$t.remmina-geometry.json" 2>&1 || true
  xprop -root _NET_CLIENT_LIST _NET_ACTIVE_WINDOW _NET_WORKAREA >"$t.root.xprop" 2>&1 || true
  xprop -id "$(printf '0x%x' "$CLIENT")" WM_NAME WM_CLASS WM_STATE _NET_WM_STATE \
        _GTK_FRAME_EXTENTS _MOTIF_WM_HINTS >"$t.client.xprop" 2>&1 || true
  xwininfo -id "$(printf '0x%x' "$FRAME")" >"$t.frame.xwininfo" 2>&1 || true
  xwininfo -root -tree >"$t.tree.xwininfo" 2>&1 || true
  (( HAVE_IMPORT )) && { import -window root "$t.png" 2>/dev/null || true; }
  echo "captured $1"
}

# --- 10. canary-native real drag (T06: XTEST press, 8-step lerp, release) ---
"$CANARY" j07 --scenario move --name remmina --timeout-secs 5 --json | tee "$R/logs/t06-move.json" || true

# --- 11. explicit root-coordinate drag with a mid-flight capture ---
cap 01-before
"$XINJECT" drag "$PX" "$PY" $((PX + 120)) $((PY + 80)) 60 25 >"$R/logs/drag.log" 2>&1 &
DRAG_PID=$!
sleep 0.7                      # one fixed settle inside a ~1.5 s drag, not a poll
cap 02-during
wait "$DRAG_PID"
sleep 0.3
cap 03-after-drag

# --- 12. real double-click on the (moved) title strip: two XTEST click pairs,
#        ~150-250 ms apart, well inside TITLE_DOUBLE_CLICK_TIMEOUT_MS=500 (controller.rs:128) ---
"$XINJECT" click $((PX + 120)) $((PY + 80)) 1 >/dev/null 2>&1
"$XINJECT" click $((PX + 120)) $((PY + 80)) 1 >/dev/null 2>&1
sleep 0.5
cap 04-after-double-click
xprop -id "$(printf '0x%x' "$CLIENT")" _NET_WM_STATE | tee "$R/logs/remmina-post-dc.xprop"

echo "--- wm log errors ---"; grep -iE 'panic|abort|error' "$R/logs/wm.log" | head -5 || true
echo "evidence: $R"
```

**Expected evidence shape**

- `j07 --scenario xtest-self-check` → `CANARY_XTEST_SELF_CHECK pass=true … send_event=false` (`scenarios/mod.rs:174-179`).
- `j07 --scenario move` → `CANARY_J07 t06-real-move pass=<bool> …`; it moves the frame by exactly (+64,+48) and asserts stability for 1 s after release (`window_interaction.rs:170-208`). `pass=false` 
- `04-after-double-click` `_NET_WM_STATE` should contain `_NET_WM_STATE_MAXIMIZED_VERT` **and** `_NET_WM_STATE_MAXIMIZED_HORZ` (`reducer.rs:313-315` → `toggle_max`; the bits are checked the same way a
- `shots/*.png` are the screenshots; `root-shot` JSON is the numeric complement (`all_zero`, `mean_r/g/b`), not an image.

---

## 3. Which "headerbar" is which (do not conflate)

- **FlameWM title strip** (what the WM drags, and where a double-click maximizes): frame band `y ∈ [frame.y+6, frame.y+37)`, `x ∈ [frame.x+6, frame.x+width-6-114)` per `window_interaction.rs:77-79,126
- **GTK3 headerbar inside the client**: a *client-area* widget. Pressing it is an app-level click, never a WM move — the pointer is delivered to the client, not to FlameWM's title-drag child.

Dragging the GTK headerbar itself is only meaningful for a CSD client (`_GTK_FRAME_EXTENTS` nonzero → `Decoration::ClientSide`, `policy.rs:180-185`), and then FlameWM has no title strip, so `j07 --sce

---

## 4. Missing / unverified binaries

Verified present **in the checkout** (directory listings):
- `.target/release/flamewm`, `.target/release/flamewm-x11-canary`, `scripts/perf/.build/xinject_drag`.

Stated present by the brief (not re-checkable here: `/usr` is outside my sandbox — `glob`/`read` on `/usr/bin` returns `permission.rejected: external_directory`):
- `Xephyr`, `Xvfb`, `/usr/bin/remmina`, `xprop`, `xwininfo`. `xdotool` absent — the recipe never needs it (`fullscreen-frames:25`).

**Required by the recipe but confirmed nowhere — treat as candidates for "missing":**

| Binary / module | Why needed | Anchored requirement | Cheap check |
|---|---|---|---|
| `xdpyinfo` | display-free scan + Xephyr readiness | `scripts/xephyr:77,170-176`; `scripts/doctor:18` | `command -v xdpyinfo` |
| `dbus-run-session` | private session bus | `scripts/xephyr:53-58` | `command -v dbus-run-session` |
| `cc` | GTK fixture build (+ helper rebuild if stale) | `build-input-helper:12`, `fullscreen-frames:68` | `command -v cc` |
| `pkg-config` module `gtk+-3.0` | fixture compile | not referenced anywhere in the repo (`grep libgtk-3-dev` → no matches) | `pkg-config --exists gtk+-3.0` |
| `import` / `identify` (ImageMagick) | PNG screenshots + black-frame gate | `explicit_shell.rs:169-178`, `xephyr:790-799` | `command -v import identify` |
| `pkg-config` module `x11 xtst` | `xinject_drag` rebuild | `build-input-helper:27` | `pkg-config --exists xtst x11` |

Optional, not needed by this recipe: `Xvfb`, `xterm`, `xauth` (Xephyr runs `-ac`, so nested clients need no cookie — `scripts/xephyr:649`).

---

## 5. Flagged / uncertain

1. **XAUTHORITY split is my design, not a repo precedent.** `scripts/xephyr` never sets `XAUTHORITY` (only `scripts/perf/fm.sh:220` and peers *unset* it for Xvfb). Xephyr must inherit the host cookie 
2. **Whether remmina is server-decorated is unknown.** If remmina publishes nonzero `_GTK_FRAME_EXTENTS`, `decoration_policy` returns `ClientSide` (`policy.rs:180-185`) and the T06 frame drag is impos
3. **`_GTK_FRAME_EXTENTS` is read but is it *re*-evaluated?** It is imported in production at `crates/flamewm-wm-x11/src/wm/mod.rs:197` and re-read on property change at `wm/events.rs:925`, so the sen
4. **Mid-drag capture is timing-based.** `xinject_drag drag` is atomic (`xinject_drag.c:132-149`); the `sleep 0.7` inside a 60×25 ms drag is a best-effort window. A deterministic "during" frame would 
5. **`-extension GLX` (`scripts/xephyr:649`) disables GLX inside Xephyr.** remmina/GTK3 may pick a GL renderer and fail to paint; the documented fallback is to drop `-extension GLX` (keeping `LIBGL_AL
6. **`click-at` is not a headerbar tool.** It SendEvents and bounds-check's against the *client* rect (`probe.rs:206-211`, `canary.rs:238-258`). Passing the frame id would put a synthetic press on the
7. **No XTEST double-click primitive means "double-click via canary" is not literally possible.** The recipe uses two `xinject_drag click` invocations (~150-250 ms apart, `xinject_drag.c:113-120`), wh
8. **All system-binary presence is unverified** (section 4). Nothing was executed, so no PASS claim about the runtime is implied.

---

## Brief contract check

- **Isolated Xephyr on a free display, own XAUTHORITY/HOME/XDG_RUNTIME_DIR + `dbus-run-session`** — MET (recipe steps 0, 3, 4, 5; anchored at `scripts/xephyr:47-59,165-176,649`, `scripts/x11-resize-ch
- **Start the FlameWM X11 WM inside it, with the exact binary name and flags** — MET: `flamewm` from `crates/flamewm-wm/Cargo.toml:32-34`, artifact `$TARGET_DIR/release/flamewm` (`x11-resize-check:7-9
- **Launch `/usr/bin/remmina` with `GDK_BACKEND=x11` and a minimal GTK3 headerbar fixture (python-free, not run)** — MET: recipe step 8; `GDK_BACKEND=x11` per `scripts/xephyr:578`; fixture is C + `pkg
- **Drive a press-move-release drag and a double-click on the headerbar with the canary, exact subcommands after reading `cli.rs`/`commands/probe.rs`** — MET **with a correction**: `cli.rs:29-59` / `p
- **Capture `root-shot` plus xprop/xwininfo before/during/after** — MET: `cap()` in step 11/12 covers before, during (best-effort, §5.4) and after; `root-shot` is a numeric census (`output.rs:28-44`),
- **List missing required binaries** — MET with a stated limit: system binaries cannot be stat'ed from this sandbox (`permission.rejected: external_directory`), so §4 separates verified-checkout artif
- **Exact `file:line` for every claim, uncertainties flagged** — MET (§1 table, §5).
- **READ-ONLY, no edits, no builds, no `git`/`cargo`** — MET: zero files written; no command executed (no shell tool exists in this session). Consequently every runtime claim in this document is *desi

Files touched: **none** (the recipe and fixture are prose for the orchestrator to place; I did not create them).

Status: PASS
