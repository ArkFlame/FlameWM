"""Install surface contract: control.in Depends sanity, maintainer scripts, flamewm-doctor.

Covers the packaging surface that the dependency table tests do not: every Depends/Recommends
entry parses as a Debian package name, the maintainer scripts exist and parse under sh and exit 0
for the normal lifecycle arguments with no tools on PATH, and flamewm-doctor is shipped and parses.
Run: python3 -I -m unittest discover -s tools -p 'test_flamewm_install_surface.py' -q
"""
import os
import re
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CONTROL = ROOT / "packaging/debian/control.in"
DEBIAN_DIR = ROOT / "packaging/debian"
MAINTAINER_SCRIPTS = ("postinst", "prerm", "postrm")
DOCTOR = ROOT / "scripts/flamewm-doctor"
PACKAGE = ROOT / "scripts/package"
INSTALL_MANIFEST = ROOT / "packaging/install-manifest.txt"
SOURCE_MANIFEST = ROOT / "packaging/source-manifest.txt"

PLACEHOLDERS = {"VERSION", "ARCH", "GLIBC", "INSTALLED_SIZE"}
DEB_NAME = re.compile(r"^[a-z0-9][a-z0-9+.\-]*$")
LIFECYCLE_ARGS = {
    "postinst": ("configure", "abort-upgrade", ""),
    "prerm": ("remove", "upgrade", "deconfigure"),
    "postrm": ("remove", "purge", "upgrade", "failed-upgrade"),
}


def control_field(name):
    """Return the raw value of one control.in field (continuation lines not used in this file)."""
    for line in CONTROL.read_text().splitlines():
        if line.startswith(name + ":"):
            return line[len(name) + 1:].strip()
    raise AssertionError(f"control.in has no {name}: field")


def dep_names(field_value):
    """Split a relationship field into the package name of each alternative, versions stripped."""
    names = []
    for entry in field_value.split(","):
        for alt in entry.split("|"):
            name = re.sub(r"\(.*?\)", "", alt).strip()
            if name:
                names.append(name)
    return names


def render(text, libexecdir="/nonexistent/libexec/flamewm"):
    return text.replace("@LIBEXECDIR@", libexecdir)


class ControlDependsSanityTests(unittest.TestCase):
    def test_placeholders_are_only_the_known_set(self):
        found = set(re.findall(r"@([A-Z0-9_]+)@", CONTROL.read_text()))
        self.assertLessEqual(found, PLACEHOLDERS, f"unknown placeholders: {sorted(found - PLACEHOLDERS)}")

    def test_glibc_floor_is_a_versioned_libc6_depend(self):
        depends = control_field("Depends")
        self.assertRegex(depends, r"libc6 \(>= @GLIBC@\)")

    def test_every_depends_name_is_a_valid_debian_name(self):
        for name in dep_names(control_field("Depends")):
            self.assertRegex(name, DEB_NAME, f"Depends entry is not a Debian package name: {name!r}")

    def test_every_recommends_and_suggests_name_is_a_valid_debian_name(self):
        for field in ("Recommends", "Suggests"):
            for name in dep_names(control_field(field)):
                self.assertRegex(name, DEB_NAME, f"{field} entry is not a Debian package name: {name!r}")

    def test_depends_has_no_duplicate_packages(self):
        names = dep_names(control_field("Depends"))
        dupes = sorted({n for n in names if names.count(n) > 1})
        self.assertEqual(dupes, [], f"duplicate Depends packages: {dupes}")

    def test_no_package_is_both_required_and_optional(self):
        required = set(dep_names(control_field("Depends")))
        optional = set(dep_names(control_field("Recommends"))) | set(dep_names(control_field("Suggests")))
        self.assertEqual(sorted(required & optional), [], "package listed in Depends and also optional")

    def test_no_stray_separators(self):
        for field in ("Depends", "Recommends", "Suggests"):
            value = control_field(field)
            self.assertFalse(value.startswith(("|", ",")), f"{field} starts with a separator")
            self.assertFalse(value.endswith(("|", ",")), f"{field} ends with a separator")
            self.assertNotIn(",,", value, f"{field} has an empty entry")
            self.assertNotIn("||", value, f"{field} has an empty alternative")

    def test_session_binaries_have_their_runtime_libs_in_depends(self):
        # Libraries that a missing install of any session component turns into a black screen.
        required = {"libx11-6", "libxkbcommon0", "libdbus-1-3", "libinput10", "libegl1", "libwayland-server0"}
        missing = sorted(required - set(dep_names(control_field("Depends"))))
        self.assertEqual(missing, [], "session runtime libraries absent from Depends")


class MaintainerScriptTests(unittest.TestCase):
    def test_maintainer_scripts_exist_with_sh_shebang(self):
        for name in MAINTAINER_SCRIPTS:
            path = DEBIAN_DIR / name
            self.assertTrue(path.is_file(), f"missing maintainer script: {path}")
            first = path.read_text().splitlines()[0]
            self.assertEqual(first, "#!/bin/sh", f"{name} must be POSIX sh")

    def test_maintainer_scripts_parse_under_sh(self):
        for name in MAINTAINER_SCRIPTS:
            # Rendered form is what dpkg runs; the placeholder must parse too, but render to be exact.
            rendered = render((DEBIAN_DIR / name).read_text())
            with tempfile.TemporaryDirectory() as tmp:
                path = Path(tmp) / name
                path.write_text(rendered)
                result = subprocess.run(["/bin/sh", "-n", str(path)], capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, f"sh -n {name}: {result.stderr.strip()}")

    def test_package_script_installs_maintainer_scripts_executable(self):
        text = PACKAGE.read_text()
        self.assertRegex(text, r"for script in postinst prerm postrm;")
        self.assertRegex(text, r"chmod 0755 \"\$STAGE/DEBIAN/\$script\"")

    def test_maintainer_scripts_exit_zero_with_no_tools_on_path(self):
        # Empty PATH: every optional tool is absent, so each step must be skipped and the script must
        # still exit 0. Nothing on the host is touched because no tool is reachable.
        for name, args in LIFECYCLE_ARGS.items():
            rendered = render((DEBIAN_DIR / name).read_text())
            with tempfile.TemporaryDirectory() as tmp:
                path = Path(tmp) / name
                path.write_text(rendered)
                empty_path = Path(tmp) / "empty-bin"
                empty_path.mkdir()
                for arg in args:
                    cmd = ["/bin/sh", str(path)] + ([arg] if arg else [])
                    result = subprocess.run(cmd, env={"PATH": str(empty_path)}, capture_output=True,
                                            text=True, timeout=30)
                    self.assertEqual(result.returncode, 0,
                                     f"{name} {arg or '<no-arg>'} exit {result.returncode}: {result.stderr}")


class FlamewmDoctorTests(unittest.TestCase):
    def test_doctor_is_present_executable_and_sh(self):
        self.assertTrue(DOCTOR.is_file(), f"missing {DOCTOR}")
        self.assertTrue(os.access(DOCTOR, os.X_OK), f"{DOCTOR} is not executable")
        self.assertEqual(DOCTOR.read_text().splitlines()[0], "#!/bin/sh")

    def test_doctor_parses_under_sh(self):
        result = subprocess.run(["/bin/sh", "-n", str(DOCTOR)], capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stderr.strip())

    def test_doctor_is_installed_and_registered(self):
        self.assertIn("usr/bin/flamewm-doctor", PACKAGE.read_text())
        self.assertIn("flamewm-doctor", INSTALL_MANIFEST.read_text())
        self.assertIn("@exec scripts/flamewm-doctor", SOURCE_MANIFEST.read_text())


if __name__ == "__main__":
    unittest.main()
