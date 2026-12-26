# shellcheck shell=bash
# One boot of the VM gate: start menu, a menu category, the desktop context menu on each head, then
# a window (Open Terminal from the context menu) maximized by double-clicking its titlebar.
# Run by scripts/vm-gate with KAB_* exported. Every check writes a PASS/FAIL/INFO line to checks.txt.
. "$KAB_LIB"
. "$(dirname "$KAB_LIB")/lib-frames.sh"

S=$KAB_SCALE
W=("$KAB_W1" "$KAB_W2")
H=("$KAB_H1" "$KAB_H2")
BX=30                            # start button: centre x in the taskbar
CAT_OFF=$(( -2216 * S / 1000 ))  # "Utilities" row relative to the start button (221.6 px at 100%)

kwait_marker READY 400 || { fr_result FAIL ready "no READY marker"; exit 1; }
kshot idle

for h in 0 1; do
  w=${W[$h]}; hh=${H[$h]}; by=$((hh - 27))
  idle=$KAB_OUT/idle-head$h.png
  y0=$((by - 420)); [ "$y0" -lt 0 ] && y0=0

  # Taskbar: the bottom band is dark (mean luminance per mille). Numbers are recorded for review.
  band=$(fr_mean_pm "$idle" 0 $((hh - 40)) "$w" 40)
  if [ "$band" -le 200 ]; then fr_result PASS "taskbar-h$h" "bottom band mean=${band}pm"
  else fr_result FAIL "taskbar-h$h" "bottom band mean=${band}pm (not dark; taskbar missing?)"; fi

  # Start menu: click the start button; the panel must appear above it.
  kpress "$h" "$BX" "$by" 0.3
  kpause 2
  kshot "start-h$h" >/dev/null
  start=$KAB_OUT/start-h$h-head$h.png
  # Measured inside the menu's own footprint (the box of changed pixels in the region), so a dark
  # menu over a dark wallpaper is not diluted by the rest of the region. The box must be menu-sized
  # and sit on the taskbar edge, or nothing counts as opened.
  box=$(fr_changed_box "$idle" "$start" 0 "$y0" 360 $((by - 40 - y0)))
  read -r bx bty bw bh <<<"$box"; d=-1
  if [ -n "$box" ] && [ "$bh" -ge 100 ] && [ $(( bty + bh )) -ge $((by - 40 - 30)) ]; then d=$(fr_diff_pm "$idle" "$start" "$bx" "$bty" "$bw" "$bh"); fi
  opened=0
  if [ "$d" -ge 50 ]; then opened=1; fr_result PASS "startmenu-h$h" "changed=${d}pm box=$box"; else fr_result FAIL "startmenu-h$h" "menu did not appear, changed=${d}pm box=${box:-none}"; fi

  # Category: click "Utilities"; its submenu must open to the right of the row.
  cy=$((by + CAT_OFF))
  kpress "$h" 120 "$cy" 0.3
  kpause 1.5
  kshot "cat-h$h" >/dev/null
  cat=$KAB_OUT/cat-h$h-head$h.png
  d=$(fr_diff_pm "$start" "$cat" 250 $((cy - 150 > 0 ? cy - 150 : 0)) 320 300)
  if [ "$d" -ge 30 ]; then fr_result PASS "category-h$h" "submenu changed=${d}pm"; else fr_result FAIL "category-h$h" "submenu did not open, changed=${d}pm"; fi

  # Dismiss with Escape; the start panel region must return to the idle state. The Utilities flyout
  # is open, and Escape closes the flyout before Start (route.rs: "a second Escape closes Start"), so
  # the first press only closes the flyout. A single press here left Start visible by design.
  kkey esc
  kpause 1
  kkey esc
  kpause 1
  kshot "closed-h$h" >/dev/null
  closed=$KAB_OUT/closed-h$h-head$h.png
  d=-1; [ "$opened" -eq 1 ] && d=$(fr_diff_pm "$idle" "$closed" "$bx" "$bty" "$bw" "$bh")
  # Without a measured open the residual is meaningless (it would be 0 for a menu that never opened).
  if [ "$opened" -ne 1 ]; then fr_result FAIL "menu-dismiss-h$h" "not measured: start menu never opened"
  elif [ "$d" -ge 0 ] && [ "$d" -le 30 ]; then fr_result PASS "menu-dismiss-h$h" "residual=${d}pm"
  else fr_result FAIL "menu-dismiss-h$h" "menu still visible after Escape, residual=${d}pm"; fi

  # Desktop context menu: right-click the desktop; the panel must appear at the pointer.
  cx=$((w / 2)); cyc=$((hh / 3))
  kpress "$h" "$cx" "$cyc" 0.3 right
  kpause 1.5
  kshot "ctx-h$h" >/dev/null
  ctx=$KAB_OUT/ctx-h$h-head$h.png
  d=$(fr_diff_pm "$closed" "$ctx" "$cx" "$cyc" 300 300)
  ctxopened=0
  if [ "$d" -ge 50 ]; then ctxopened=1; fr_result PASS "contextmenu-h$h" "changed=${d}pm"; else fr_result FAIL "contextmenu-h$h" "no context menu, changed=${d}pm"; fi
  kkey esc
  kpause 1
  kshot "ctxclosed-h$h" >/dev/null
  ctxclosed=$KAB_OUT/ctxclosed-h$h-head$h.png
  d=$(fr_diff_pm "$closed" "$ctxclosed" "$cx" "$cyc" 300 300)
  if [ "$ctxopened" -ne 1 ]; then fr_result FAIL "ctx-dismiss-h$h" "not measured: context menu never opened"
  elif [ "$d" -ge 0 ] && [ "$d" -le 30 ]; then fr_result PASS "ctx-dismiss-h$h" "residual=${d}pm"
  else fr_result FAIL "ctx-dismiss-h$h" "context menu still visible after Escape, residual=${d}pm"; fi
done

# Maximize: Open Terminal from the desktop context menu on head 0 (item sits at +80,+20 px from the
# click point in the reference frames), then double-click the new window's titlebar.
hh=${H[0]}; cx=$((W[0] / 2)); cyc=$((hh / 3))
kshot pre-term >/dev/null
kpress 0 "$cx" "$cyc" 0.3 right
kpause 1.5
kpress 0 $((cx + 80)) $((cyc + 20)) 0.3
kpause 4
kshot term-open >/dev/null
open0=$(fr_bbox_changed "$KAB_OUT/pre-term-head0.png" "$KAB_OUT/term-open-head0.png")
open1=$(fr_bbox_changed "$KAB_OUT/pre-term-head1.png" "$KAB_OUT/term-open-head1.png")
echo "window bbox head0=$open0 head1=$open1"
if [ -z "$open0" ] && [ -z "$open1" ]; then
  fr_result FAIL "window-open" "no terminal window after Open Terminal"
else
  hid=0; geo=$open0
  [ -z "$open0" ] && { hid=1; geo=$open1; }
  IFS=' +x' read -r bw bh bx bY <<< "$geo"
  tx=$((bx + bw / 2)); ty=$((bY + 12))
  kmove "$hid" "$tx" "$ty"; kpause 0.5
  kbtn true; kpause 0.08; kbtn false; kpause 0.08; kbtn true; kpause 0.08; kbtn false
  kpause 2
  kshot maximized >/dev/null
  full=$(fr_bbox_changed "$KAB_OUT/pre-term-head$hid.png" "$KAB_OUT/maximized-head$hid.png")
  IFS=' +x' read -r mw mh mx mY <<< "$full"
  W0=${W[$hid]}; H0=${H[$hid]}
  if [ -n "$full" ] && [ "$mw" -ge $((W0 * 9 / 10)) ] && [ "$mh" -ge $((H0 * 8 / 10)) ]; then
    fr_result PASS "maximize" "head$hid window ${geo} -> ${full}"
  else
    fr_result FAIL "maximize" "head$hid window ${geo} -> ${full:-none}"
  fi
fi
fr_result INFO "frames" "pointer alignment, blur and blank areas are judged by eye from the PNG frames"
