#!/usr/bin/env python3
"""Executed Start-menu hover proof on a private Xvfb session (no host display touched).

Opens the Start menu with Super+Space and proves one hover owner at a time:

  1. hovering a row highlights exactly one row (the changed region against the open menu is no
     taller than one row and no wider than the menu);
  2. moving to the next row erases the previous highlight: the first row's pixels return to the
     pre-hover baseline;
  3. moving back reproduces the first highlight (same rectangle, same pixels).

Usage: start_hover_proof.py BIN_DIR OUT_DIR   (BIN_DIR has flamewm, flamewm-session,
flamewm-shell, flamewm-desktop; OUT_DIR must be absolute). Prints PASS/FAIL; exit 0 only when
every check passed.
"""
import os
import shutil
import subprocess
import sys
import time

from PIL import Image, ImageChops
from Xlib import X, XK
from Xlib import display as xdisplay
from Xlib.ext import xtest

ROW_LIMIT = 90  # px: a single app/category row is up to ~40 px; 90 tolerates the ring


def free_display():
    for number in range(200, 250):
        if not os.path.exists(f"/tmp/.X11-unix/X{number}") and not os.path.exists(
            f"/tmp/.X{number}-lock"
        ):
            return f":{number}"
    raise SystemExit("FAIL no free display in :200-:249")


def diff_box(a, b):
    """Bounding box of differing pixels, or None."""
    return ImageChops.difference(a, b).getbbox()


def crop(image, box):
    return image.crop(box)


def changed_pixels(a, b, box):
    """Number of pixels that differ inside `box` (RGB bytes, no per-pixel objects)."""
    data = ImageChops.difference(a.crop(box), b.crop(box)).tobytes()
    return sum(1 for i in range(0, len(data), 3) if data[i : i + 3] != b"\0\0\0")


def run(bin_dir, out):
    out = os.path.abspath(out)
    display_name = free_display()
    os.makedirs(os.path.join(out, "home", ".config"), exist_ok=True)
    bindir = os.path.join(out, "bin")
    os.makedirs(bindir, exist_ok=True)
    for name in ("flamewm", "flamewm-session", "flamewm-shell", "flamewm-desktop"):
        shutil.copy(os.path.join(bin_dir, name), bindir)
    verdicts = []

    def check(label, ok, detail=""):
        verdicts.append(bool(ok))
        print("PASS" if ok else "FAIL", label, detail, flush=True)

    xvfb = subprocess.Popen(
        ["Xvfb", display_name, "-screen", "0", "1280x800x24", "-nolisten", "tcp", "-noreset"],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    session = None
    try:
        for _ in range(50):
            if os.path.exists(f"/tmp/.X11-unix/X{display_name[1:]}"):
                break
            time.sleep(0.2)
        env = dict(
            os.environ,
            DISPLAY=display_name,
            HOME=os.path.join(out, "home"),
            XDG_CONFIG_HOME=os.path.join(out, "home", ".config"),
            XDG_DATA_HOME=os.path.join(out, "home", ".local/share"),
            XDG_RUNTIME_DIR=out,
            TMPDIR=out,
            XDG_CURRENT_DESKTOP="FlameWM",
            PATH=f"{bindir}:/usr/bin:/bin",
            LANG="C.UTF-8",
        )
        env.pop("WAYLAND_DISPLAY", None)
        session = subprocess.Popen(
            ["dbus-run-session", "--", os.path.join(bindir, "flamewm-session")],
            env=env,
            start_new_session=True,
            stdout=open(os.path.join(out, "session.out"), "w"),
            stderr=subprocess.STDOUT,
        )
        d = xdisplay.Display(display_name)
        root = d.screen().root

        def shot(name):
            path = os.path.join(out, name + ".png")
            subprocess.run(
                ["import", "-window", "root", path],
                check=True,
                env=dict(os.environ, DISPLAY=display_name),
            )
            return Image.open(path).convert("RGB")

        def ready():
            prop = root.get_full_property(d.intern_atom("_NET_SUPPORTING_WM_CHECK"), X.AnyPropertyType)
            return bool(prop and prop.value)

        for _ in range(120):
            if ready():
                break
            time.sleep(0.5)
        check("session claims the root window", ready())
        time.sleep(6)

        def press(name, wait=0.4):
            code = d.keysym_to_keycode(XK.string_to_keysym(name))
            xtest.fake_input(d, X.KeyPress, code)
            d.sync()
            xtest.fake_input(d, X.KeyRelease, code)
            d.sync()
            time.sleep(wait)

        def move(x, y, wait=0.35):
            xtest.fake_input(d, X.MotionNotify, x=int(x), y=int(y))
            d.sync()
            time.sleep(wait)

        def chord(mod, name, wait=0.6):
            mod_code = d.keysym_to_keycode(XK.string_to_keysym(mod))
            code = d.keysym_to_keycode(XK.string_to_keysym(name))
            xtest.fake_input(d, X.KeyPress, mod_code)
            d.sync()
            time.sleep(0.1)
            xtest.fake_input(d, X.KeyPress, code)
            xtest.fake_input(d, X.KeyRelease, code)
            xtest.fake_input(d, X.KeyRelease, mod_code)
            d.sync()
            time.sleep(wait)

        # Park outside the menu area: opening under the pointer would paint a hover into the
        # baseline and make the "old highlight erased" comparison meaningless.
        move(5, 5, wait=0.5)
        closed = shot("00-closed")
        chord("Super_L", "space", wait=1.5)
        opened = shot("01-open")
        menu = diff_box(closed, opened)
        check("Super+Space opens the Start menu", menu is not None, f"box={menu}")
        if menu is None:
            return all(verdicts)
        mx0, my0, mx1, my1 = menu
        mid_x = (mx0 + mx1) // 2

        # Scan down the menu for the first row that reacts to the pointer.
        first = None
        for y in range(my0 + 4, my1 - 4, 8):
            move(mid_x, y)
            frame = shot("scan")
            box = diff_box(opened, frame)
            if box and (box[2] - box[0]) > 40:
                first = (y, box, frame)
                break
        check("a menu row reacts to hover", first is not None, f"scan_y={None if first is None else first[0]}")
        if first is None:
            return all(verdicts)
        y1, box1, hover1 = first
        row_h = box1[3] - box1[1]
        row_w = box1[2] - box1[0]
        check(
            "hover highlights exactly one row",
            row_h <= ROW_LIMIT and row_w <= (mx1 - mx0),
            f"changed={row_w}x{row_h} menu={(mx1 - mx0)}x{(my1 - my0)}",
        )

        # Walk down to the next reacting row (search below the first row's rect).
        second = None
        for y in range(box1[3] + 2, my1 - 4, 8):
            move(mid_x, y)
            frame = shot("scan2")
            box = diff_box(opened, frame)
            if box and (box[2] - box[0]) > 40 and box[3] > box1[3] + 4:
                second = (y, box, frame)
                break
        check("a second row reacts below the first", second is not None)
        if second is None:
            return all(verdicts)
        _y2, box2, hover2 = second
        check(
            "second hover is also a single row",
            (box2[3] - box2[1]) <= ROW_LIMIT,
            f"changed={(box2[2] - box2[0])}x{(box2[3] - box2[1])}",
        )
        # The first row must be back to its pre-hover pixels (old highlight erased).
        restored = changed_pixels(opened, hover2, box1)
        area = max(1, (box1[2] - box1[0]) * (box1[3] - box1[1]))
        check(
            "leaving a row erases its highlight",
            restored <= area // 50,
            f"changed_px={restored} of {area}",
        )

        # Re-hover the first row: same rectangle and the same pixels.
        move(mid_x, y1)
        hover3 = shot("04-rehover")
        box3 = diff_box(opened, hover3)
        check(
            "re-hover reproduces the first highlight",
            box3 is not None and abs(box3[1] - box1[1]) <= 2 and abs(box3[3] - box1[3]) <= 2,
            f"first={box1} again={box3}",
        )
        again = changed_pixels(hover1, hover3, box1)
        check(
            "re-hover pixels match the first hover",
            again <= area // 50,
            f"changed_px={again} of {area}",
        )
        d.flush()
        return all(verdicts)
    finally:
        if session is not None and session.poll() is None:
            try:
                os.killpg(session.pid, 15)
            except ProcessLookupError:
                pass
            session.wait(timeout=10)
        xvfb.terminate()
        xvfb.wait(timeout=10)


if __name__ == "__main__":
    if len(sys.argv) != 3:
        print(__doc__, file=sys.stderr)
        sys.exit(2)
    if not os.path.isabs(sys.argv[2]):
        print("OUT_DIR must be an absolute path", file=sys.stderr)
        sys.exit(2)
    sys.exit(0 if run(sys.argv[1], sys.argv[2]) else 1)
