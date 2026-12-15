#!/usr/bin/env python3
"""Executed Open With proof for flamewm-explorer on a private Xvfb (no WM, private bus address).

Presses Enter on a file with no default handler, which opens the chooser through the real XDG
path, then drives the chooser with the keyboard:

  1. Tab reaches the footer Open button and Enter launches the chosen app exactly once and does
     not write mimeapps.list;
  2. reopening and walking to Always open persists the association in mimeapps.list for the
     file's MIME, still launches exactly once, and a later plain Enter uses that default without
     the chooser (XDG persistence).

Usage: openwith_proof.py BIN_DIR OUT_DIR   (BIN_DIR contains flamewm-explorer; OUT_DIR must be
absolute). Prints PASS/FAIL per check; exit 0 only when every check passed.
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

TITLE = "FlameWM Explorer"
FILE = "mystery.zzz"
APP = "testopener.desktop"


def free_display():
    for number in range(120, 200):
        if not os.path.exists(f"/tmp/.X11-unix/X{number}"):
            return f":{number}"
    raise SystemExit("FAIL no free display")


def run(bin_dir, out):
    out = os.path.abspath(out)
    os.makedirs(out, exist_ok=True)
    os.chmod(out, 0o700)
    display = free_display()
    home = os.path.join(out, "home")
    work = os.path.join(home, "work")
    apps = os.path.join(home, ".local/share/applications")
    os.makedirs(os.path.join(work), exist_ok=True)
    os.makedirs(apps, exist_ok=True)
    target = os.path.join(work, FILE)
    with open(target, "w") as handle:
        handle.write("payload\n")
    marker = os.path.join(out, "launched.txt")
    launcher = os.path.join(out, "launch.sh")
    with open(launcher, "w") as handle:
        handle.write("#!/bin/sh\nprintf '%s\\n' \"$1\" >> \"%s\"\n" % ("%s", marker))
    os.chmod(launcher, 0o755)
    with open(os.path.join(apps, APP), "w") as handle:
        handle.write(
            "[Desktop Entry]\nType=Application\nName=Test Opener\n"
            f"Exec={launcher} %f\nMimeType=application/octet-stream;text/plain;\n"
        )
    config_home = os.path.join(home, ".config")
    verdicts = []

    def check(label, ok, detail=""):
        verdicts.append(bool(ok))
        print("PASS" if ok else "FAIL", label, detail, flush=True)

    def launches():
        try:
            with open(marker) as handle:
                return [line.strip() for line in handle if line.strip()]
        except FileNotFoundError:
            return []

    def association():
        # The writer uses the desktop-specific name first (XDG_CURRENT_DESKTOP=FlameWM gives
        # flamewm-mimeapps.list) and falls back to mimeapps.list, so read every config file.
        text = []
        try:
            names = sorted(os.listdir(config_home))
        except FileNotFoundError:
            return ""
        for name in names:
            if name == "mimeapps.list" or name.endswith("-mimeapps.list"):
                with open(os.path.join(config_home, name)) as handle:
                    text.append(handle.read())
        return "".join(text)

    bindir = os.path.join(out, "bin")
    os.makedirs(bindir, exist_ok=True)
    shutil.copy(os.path.join(bin_dir, "flamewm-explorer"), bindir)
    xvfb = subprocess.Popen(
        ["Xvfb", display, "-screen", "0", "1280x800x24", "-nolisten", "tcp", "-noreset"],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    proc = None
    try:
        for _ in range(50):
            if os.path.exists(f"/tmp/.X11-unix/X{display[1:]}"):
                break
            time.sleep(0.2)
        env = dict(
            os.environ,
            DISPLAY=display,
            HOME=home,
            XDG_CONFIG_HOME=os.path.join(home, ".config"),
            XDG_DATA_HOME=os.path.join(home, ".local/share"),
            XDG_RUNTIME_DIR=out,
            TMPDIR=out,
            XDG_CURRENT_DESKTOP="FlameWM",
            LANG="C.UTF-8",
            PATH=f"{bindir}:/usr/local/bin:/usr/bin:/bin",
        )
        env.pop("WAYLAND_DISPLAY", None)
        env["DBUS_SESSION_BUS_ADDRESS"] = f"unix:path={out}/absent.sock"
        proc = subprocess.Popen(
            [os.path.join(bindir, "flamewm-explorer"), work],
            env=env,
            start_new_session=True,
            stdout=open(os.path.join(out, "explorer.out"), "w"),
            stderr=subprocess.STDOUT,
        )
        d = xdisplay.Display(display)
        root = d.screen().root

        def find_window():
            found = []

            def walk(w):
                try:
                    name = w.get_wm_name()
                except Exception:  # noqa: BLE001
                    name = None
                if name == TITLE:
                    found.append(w)
                for child in w.query_tree().children:
                    walk(child)

            walk(root)
            return found

        window = None
        for _ in range(60):
            found = find_window()
            if found:
                window = found[0]
                break
            time.sleep(0.5)
        check("explorer window opens", window is not None, f"title={TITLE!r}")
        if window is None:
            return all(verdicts)
        time.sleep(8)
        window.set_input_focus(X.RevertToParent, X.CurrentTime)
        d.sync()
        time.sleep(1)
        geometry = window.get_geometry()
        origin = window.translate_coords(root, 0, 0)
        # No WM centres the window, so it can sit partly off-screen: crop only the visible
        # intersection with the root, never a padded region.
        screen = root.get_geometry()
        box = (
            max(0, origin.x),
            max(0, origin.y),
            min(screen.width, origin.x + geometry.width),
            min(screen.height, origin.y + geometry.height),
        )
        print(
            f"window geometry={geometry.width}x{geometry.height} origin=({origin.x},{origin.y}) box={box}",
            flush=True,
        )

        def shot(name):
            path = os.path.join(out, name + ".png")
            subprocess.run(
                ["import", "-window", "root", path],
                check=True,
                env=dict(os.environ, DISPLAY=display),
            )
            return Image.open(path).convert("RGB").crop(box)

        def changed(a, b):
            return ImageChops.difference(a, b).getbbox() is not None

        def key(name, wait=0.8, mods=()):
            codes = [d.keysym_to_keycode(XK.string_to_keysym(m)) for m in mods]
            code = d.keysym_to_keycode(XK.string_to_keysym(name))
            for c in codes:
                xtest.fake_input(d, X.KeyPress, c)
            d.sync()
            time.sleep(0.15)
            xtest.fake_input(d, X.KeyPress, code)
            d.sync()
            time.sleep(0.05)
            xtest.fake_input(d, X.KeyRelease, code)
            for c in reversed(codes):
                xtest.fake_input(d, X.KeyRelease, c)
            d.sync()
            time.sleep(wait)

        base = shot("base")
        time.sleep(2)
        base = shot("base2")
        # Down selects the first (only) row; Enter opens it, and with no default handler the
        # chooser appears through the real XDG resolution path.
        key("Down", wait=0.8)
        key("Return", wait=5.0)
        with_chooser = shot("chooser-open")
        check("opening an unassociated file shows the chooser", changed(base, with_chooser))
        # Rows hold the default focus: Enter opens the selected app.
        key("Return", wait=3.5)
        first = launches()
        check("Open launches the chosen app exactly once", len(first) == 1, f"launches={first}")
        check("Open does not write the association", association() == "", f"mimeapps={association()!r}")

        # Reopen and choose Always open: Tab to Open, Tab to Always open, Enter.
        key("Return", wait=4.0)
        key("Tab", wait=0.5)
        key("Tab", wait=0.5)
        key("Return", wait=4.0)
        second = launches()
        body = association()
        with open(target, "w") as handle:
            handle.write("payload\n")
        check("Always open launches exactly once more", len(second) == 2, f"launches={second}")
        # The file's MIME is what `xdg-mime query filetype` reports for it (text/plain for the
        # fixture), and only that association may be written.
        check(
            "Always open persists the association for the file MIME",
            "text/plain=testopener.desktop;" in body,
            f"mimeapps={body!r}",
        )
        # A later plain Enter resolves through the persisted default, no chooser.
        before_default = shot("before-default")
        key("Return", wait=3.0)
        third = launches()
        check("persisted default launches without the chooser", len(third) == 3, f"launches={third}")
        check("default open shows no chooser", not changed(before_default, shot("after-default")))
        d.flush()
        return all(verdicts)
    finally:
        if proc is not None and proc.poll() is None:
            try:
                os.killpg(proc.pid, 15)
            except ProcessLookupError:
                pass
            proc.wait(timeout=10)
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
