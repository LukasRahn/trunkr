#!/usr/bin/env python3
"""Exercise the real package builder with small, executable ELF fixtures. Linux only."""
from pathlib import Path
import os
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "ci/linux/package.sh"


def run(*args, **kwargs):
    return subprocess.run(args, text=True, capture_output=True, **kwargs)


class PackageTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="manifold package test ")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.bins = self.root / "binaries"
        self.out = self.root / "output"
        self.bins.mkdir()
        source = self.root / "fixture.c"
        source.write_text(
            '#include <stdio.h>\nint main(void) { puts("native package fixture"); return 0; }\n'
        )
        result = run("cc", str(source), "-o", str(self.bins / "manifold-native"))
        self.assertEqual(result.returncode, 0, result.stderr)
        for helper in ["manifold-askpass", "manifold-holder"]:
            shutil.copy2(self.bins / "manifold-native", self.bins / helper)
        (self.bins / ".env").write_text("must never ship")
        (self.bins / "unrelated.txt").write_text("must never ship")

    def package(self, version="0.0.0"):
        return run("bash", str(SCRIPT), version, str(self.bins), str(self.out))

    @unittest.skipUnless(os.environ.get("MANIFOLD_APPIMAGE"), "downloads the AppImage tools")
    def test_appimage_runs_with_the_helper_beside_the_app(self):
        result = run("bash", str(ROOT / "ci/linux/appimage.sh"), "0.0.0",
                     str(self.bins), str(self.out))
        self.assertEqual(result.returncode, 0, result.stderr)
        image = self.out / f"manifold-native-0.0.0-{os.uname().machine}.AppImage"
        self.assertEqual(result.stdout.strip(), str(image))
        env = {**os.environ, "APPIMAGE_EXTRACT_AND_RUN": "1"}
        ran = run(str(image), env=env, cwd=self.root)
        self.assertEqual((ran.returncode, ran.stdout.strip()), (0, "native package fixture"),
                         ran.stderr)
        result = run(str(image), "--appimage-extract", cwd=self.root)
        self.assertEqual(result.returncode, 0, result.stderr)
        tree = self.root / "squashfs-root"
        for name in ["usr/bin/manifold-native", "usr/bin/manifold-askpass",
                     "usr/bin/manifold-holder"]:
            self.assertTrue(os.access(tree / name, os.X_OK), name)
        self.assertEqual(os.readlink(tree / "AppRun"), "usr/bin/manifold-native")
        self.assertIn("Name=Manifold Native", (tree / "manifold-native.desktop").read_text())
        self.assertEqual({path.name for path in tree.rglob(".env")}, set())

    def test_package_metadata_payload_and_executables(self):
        result = run("bash", "-c", 'umask 077; exec bash "$@"', "package-test",
                     str(SCRIPT), "0.0.0", str(self.bins), str(self.out))
        self.assertEqual(result.returncode, 0, result.stderr)
        arch = run("dpkg", "--print-architecture").stdout.strip()
        deb = self.out / f"manifold-native_0.0.0_{arch}.deb"
        self.assertTrue(deb.is_file(), result.stdout)
        fields = run("dpkg-deb", "-f", str(deb)).stdout
        for expected in [
            "Package: manifold-native\n", "Version: 0.0.0\n",
            f"Architecture: {arch}\n", "libc6 (>=", "libvulkan1", "libegl1",
            "libxkbcommon-x11-0", "openssh-client", "fonts-dejavu-core", "bubblewrap",
            "xdg-dbus-proxy",
            "Recommends: gnome-keyring\n", "Maintainer: Manifold <",
        ]:
            self.assertIn(expected, fields)
        extracted = self.root / "extracted"
        result = run("dpkg-deb", "-x", str(deb), str(extracted))
        self.assertEqual(result.returncode, 0, result.stderr)
        expected_files = {
            "usr/bin/manifold-native", "usr/bin/manifold-askpass", "usr/bin/manifold-holder",
            "usr/share/applications/manifold-native.desktop",
            "usr/share/icons/hicolor/scalable/apps/manifold-native.svg",
            "usr/share/doc/manifold-native/copyright",
            "usr/share/doc/manifold-native/LICENSE",
            "usr/share/doc/manifold-native/THIRD-PARTY-NOTICES.txt",
        }
        actual_files = {str(p.relative_to(extracted)) for p in extracted.rglob("*") if p.is_file()}
        self.assertEqual(actual_files, expected_files)
        for name in ["manifold-native", "manifold-askpass", "manifold-holder"]:
            binary = extracted / "usr/bin" / name
            self.assertEqual(binary.stat().st_mode & 0o777, 0o755)
            self.assertEqual(run(str(binary)).stdout, "native package fixture\n")
            self.assertEqual(binary.read_bytes(), (self.bins / name).read_bytes())
        desktop = (extracted / "usr/share/applications/manifold-native.desktop").read_text()
        self.assertIn("Exec=manifold-native\n", desktop)
        self.assertIn("Icon=manifold-native\n", desktop)
        self.assertIn("Terminal=false\n", desktop)
        # The window's app id (`linux_app_id`) matches the entry on X11 too; the spec wants
        # `System` beside `TerminalEmulator`.
        self.assertIn("StartupWMClass=manifold-native\n", desktop)
        self.assertIn("Categories=System;TerminalEmulator;", desktop)
        entries = run("dpkg-deb", "-c", str(deb))
        self.assertEqual(entries.returncode, 0, entries.stderr)
        self.assertTrue(all(line.split()[1] == "root/root" for line in entries.stdout.splitlines()))
        self.assertTrue(all(line.startswith("drwxr-xr-x") for line in entries.stdout.splitlines() if line.startswith("d")))
        # A rerun must replace only its own output, preserving unrelated artifacts.
        keep = self.out / "keep.txt"
        keep.write_text("keep")
        rerun = self.package("0.0.0")
        self.assertEqual(rerun.returncode, 0, rerun.stderr)
        self.assertEqual(keep.read_text(), "keep")

    def test_missing_helper_is_refused(self):
        for helper in ["manifold-askpass", "manifold-holder"]:
            with self.subTest(helper=helper):
                (self.bins / helper).unlink()
                result = self.package()
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(helper, result.stderr)
                self.assertEqual(list(self.out.glob("*.deb")), [])
                shutil.copy2(self.bins / "manifold-native", self.bins / helper)

    def test_invalid_versions_are_refused(self):
        for version in ["", "../escape", "1.0\nDepends: malicious", "-1", "1/2", "latest"]:
            with self.subTest(version=version):
                result = self.package(version)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("version", result.stderr.lower())
        self.assertEqual(list(self.out.glob("*.deb")), [])

    def test_non_elf_input_is_refused(self):
        (self.bins / "manifold-native").write_text("#!/bin/sh\nexit 0\n")
        result = self.package()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("ELF", result.stderr)

    def test_wrong_helper_architecture_is_refused(self):
        helper = self.bins / "manifold-askpass"
        data = bytearray(helper.read_bytes())
        # e_machine is independent of dpkg architecture naming. Change it to AArch64 or x86-64.
        current = int.from_bytes(data[18:20], "little")
        data[18:20] = (183 if current != 183 else 62).to_bytes(2, "little")
        helper.write_bytes(data)
        result = self.package()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("architecture", result.stderr.lower())
        self.assertEqual(list(self.out.glob("*.deb")), [])


if __name__ == "__main__":
    unittest.main(verbosity=2)
