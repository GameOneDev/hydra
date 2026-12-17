"""Tests for update_info.py (fork). release.yml runs them before it writes the
release's update info: python3 -I tools/release/test_update_info.py
"""

import base64
import hashlib
import importlib.util
import os
import tempfile
import unittest

_spec = importlib.util.spec_from_file_location(
    "update_info", os.path.join(os.path.dirname(os.path.abspath(__file__)), "update_info.py")
)
update_info = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(update_info)

VERSION = "5.0.3-beta.1"
NAMES = [
    f"Hydra-{VERSION}-linux-amd64.deb",
    f"Hydra-{VERSION}-linux-x86_64.rpm",
    f"Hydra-{VERSION}-linux-x86_64.AppImage",
    f"Hydra-{VERSION}-macos-arm64.zip",
    f"Hydra-{VERSION}-macos-x64.zip",
    f"Hydra-{VERSION}-windows-arm64-setup.exe",
    f"Hydra-{VERSION}-windows-arm64-portable.zip",
    f"Hydra-{VERSION}-windows-x64-setup.exe",
    f"Hydra-{VERSION}-windows-x64-portable.zip",
]
DATE = "2026-12-16T10:00:00.000Z"


def parse(text):
    """Just enough YAML for the files update_info.py writes."""
    info, files = {}, []
    for line in text.splitlines():
        if line == "files:":
            continue
        stripped = line.strip()
        if stripped.startswith("- "):
            files.append({})
            stripped = stripped[2:]
        key, _, value = stripped.partition(": ")
        if value.startswith("'"):
            value = value[1:-1].replace("''", "'")
        else:
            value = int(value)
        (files[-1] if line.startswith("  ") else info)[key] = value
    info["files"] = files
    return info


class UpdateInfoTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.packages = os.path.join(self.tmp.name, "packages")
        self.out = os.path.join(self.tmp.name, "out")
        os.makedirs(self.packages)
        for name in NAMES:
            self.add(name)

    def tearDown(self):
        self.tmp.cleanup()

    def add(self, name):
        with open(os.path.join(self.packages, name), "wb") as f:
            f.write(name.encode())

    def read(self, name):
        with open(os.path.join(self.out, name), encoding="utf-8") as f:
            return parse(f.read())

    def write(self, v4=()):
        return update_info.write(VERSION, self.packages, self.out, list(v4), DATE)

    def test_latest_lists_everything_with_the_x64_setup_first(self):
        written = self.write()
        self.assertEqual([os.path.basename(p) for p in written], ["latest.yml"])
        info = self.read("latest.yml")
        urls = [f["url"] for f in info["files"]]
        self.assertEqual(urls[0], f"Hydra-{VERSION}-windows-x64-setup.exe")
        self.assertEqual(sorted(urls), sorted(NAMES))
        # Electron Hydra's findFile: the first .exe
        self.assertEqual(next(u for u in urls if u.endswith(".exe")), urls[0])
        self.assertEqual(info["path"], urls[0])
        self.assertEqual(info["sha512"], info["files"][0]["sha512"])
        self.assertEqual(info["version"], VERSION)
        self.assertEqual(info["releaseDate"], DATE)

    def test_hashes_are_electron_builders(self):
        self.write()
        for entry in self.read("latest.yml")["files"]:
            data = entry["url"].encode()
            expected = base64.b64encode(hashlib.sha512(data).digest()).decode()
            self.assertEqual(entry["sha512"], expected)
            self.assertEqual(entry["size"], len(data))

    def test_v4_files(self):
        written = self.write(["windows-arm64", "linux", "mac"])
        self.assertEqual(
            sorted(os.path.basename(p) for p in written),
            ["latest-arm64.yml", "latest-linux.yml", "latest-mac.yml", "latest.yml"],
        )
        arm = [f["url"] for f in self.read("latest-arm64.yml")["files"]]
        self.assertEqual(arm[0], f"Hydra-{VERSION}-windows-arm64-setup.exe")
        self.assertTrue(all("arm64" in u for u in arm))
        linux = [f["url"] for f in self.read("latest-linux.yml")["files"]]
        # the AppImage first (the legacy top-level path), then the deb and
        # the rpm v4's DebUpdater and RpmUpdater look for
        self.assertEqual(
            linux,
            [
                f"Hydra-{VERSION}-linux-x86_64.AppImage",
                f"Hydra-{VERSION}-linux-amd64.deb",
                f"Hydra-{VERSION}-linux-x86_64.rpm",
            ],
        )
        mac = [f["url"] for f in self.read("latest-mac.yml")["files"]]
        self.assertEqual(mac, [f"Hydra-{VERSION}-macos-x64.zip", f"Hydra-{VERSION}-macos-arm64.zip"])

    def test_missing_x64_setup_fails(self):
        os.remove(os.path.join(self.packages, f"Hydra-{VERSION}-windows-x64-setup.exe"))
        with self.assertRaises(update_info.Failure):
            self.write()

    def test_missing_v4_package_fails(self):
        os.remove(os.path.join(self.packages, f"Hydra-{VERSION}-windows-arm64-setup.exe"))
        self.write()  # latest.yml alone doesn't need it
        with self.assertRaises(update_info.Failure):
            self.write(["windows-arm64"])

    def test_spaces_and_other_versions_fail(self):
        self.add("Hydra Neo-5.0.3-beta.1-linux-x86_64.zip")
        with self.assertRaises(update_info.Failure):
            self.write()
        os.remove(os.path.join(self.packages, "Hydra Neo-5.0.3-beta.1-linux-x86_64.zip"))
        self.add("Hydra-5.0.2-linux-x86_64.zip")
        with self.assertRaises(update_info.Failure):
            self.write()

    def test_arm_names_are_never_x64(self):
        self.assertEqual(update_info.arch_of("Hydra-5.0.3-windows-arm64.zip"), "arm64")
        self.assertEqual(update_info.arch_of("Hydra-5.0.3-linux-aarch64.AppImage"), "arm64")
        self.assertEqual(update_info.arch_of("Hydra-5.0.3-linux-x86_64.AppImage"), "x64")
        self.assertEqual(update_info.platform_of("Hydra-5.0.3-macos-x64.zip"), "mac")
        self.assertIsNone(update_info.platform_of("hydra-linux-windows.zip"))

    def test_bad_input_fails(self):
        with self.assertRaises(update_info.Failure):
            update_info.write("five", self.packages, self.out, [], DATE)
        with self.assertRaises(update_info.Failure):
            self.write(["android"])


if __name__ == "__main__":
    unittest.main()
