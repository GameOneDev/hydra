#!/usr/bin/env python3
"""Writes a fork release's electron-builder update info files (fork).

  update_info.py --version 5.0.3 --packages dist/ --out out/ \
      [--v4 windows-arm64,linux,mac] [--release-date 2026-12-16T10:00:00.000Z]

latest.yml lists every package in --packages (Hydra's updater, hydra-update's
github.rs, picks its own file by name: platform, architecture and kind). The
Windows x64 setup .exe comes first and the legacy top-level path / sha512
point at it: Electron Hydra (v4) on Windows x64 reads this same file and
runs the first .exe in it.

--v4 also writes the files only Electron Hydra reads (stable releases):
  windows-arm64  latest-arm64.yml  the Windows ARM64 setup .exe first
  linux          latest-linux.yml  the x86_64 AppImage first, then the deb
                                   and the rpm (see plan())
  mac            latest-mac.yml    the macOS zips (v4 never installs them)

Each file is {url, sha512 (base64, like electron-builder), size}. Fails when
a file one of them needs is missing. Python 3 standard library only; run it
with python3 -I.
"""

import argparse
import base64
import datetime
import hashlib
import os
import re
import sys

HASH_CHUNK_BYTES = 1 << 20
PACKAGE_EXTENSIONS = (".zip", ".exe", ".appimage", ".deb", ".rpm", ".dmg")
V4_FILES = {
    "windows-arm64": "latest-arm64.yml",
    "linux": "latest-linux.yml",
    "mac": "latest-mac.yml",
}
SEMVER = re.compile(r"^\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?(\+[0-9A-Za-z.-]+)?$")


class Failure(Exception):
    pass


def platform_of(name):
    """The platform word in a package name (as hydra-update's github.rs)."""
    name = name.lower()
    named = []
    if "windows" in name:
        named.append("windows")
    if "linux" in name:
        named.append("linux")
    if "macos" in name or "mac" in name or "darwin" in name:
        named.append("mac")
    if len(named) == 1:
        return named[0]
    if named:
        return None
    extension = name.rsplit(".", 1)[-1]
    return {
        "appimage": "linux",
        "deb": "linux",
        "rpm": "linux",
        "dmg": "mac",
        "exe": "windows",
    }.get(extension)


def arch_of(name):
    name = name.lower()
    if "arm64" in name or "aarch64" in name:
        return "arm64"
    if any(word in name for word in ("x64", "x86_64", "x86-64", "amd64")):
        return "x64"
    return None


def is_setup(name):
    return name.lower().endswith(".exe")


def sha512_base64(path):
    digest = hashlib.sha512()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(HASH_CHUNK_BYTES), b""):
            digest.update(chunk)
    return base64.b64encode(digest.digest()).decode("ascii")


def packages_in(folder):
    names = sorted(
        name
        for name in os.listdir(folder)
        if name.lower().endswith(PACKAGE_EXTENSIONS)
        and os.path.isfile(os.path.join(folder, name))
    )
    for name in names:
        # GitHub replaces spaces in asset names, so the URL wouldn't match
        if any(c.isspace() for c in name):
            raise Failure(f"{name}: a release file name can't have spaces")
    return names


def pick(names, platform, arch, extension):
    found = [
        n
        for n in names
        if platform_of(n) == platform
        and arch_of(n) == arch
        and n.lower().endswith(extension)
    ]
    if len(found) > 1:
        raise Failure(f"more than one {platform} {arch} {extension}: {', '.join(found)}")
    return found[0] if found else None


def need(names, platform, arch, extension, why):
    name = pick(names, platform, arch, extension)
    if not name:
        raise Failure(f"no {platform} {arch} {extension} package ({why})")
    return name


def quote(text):
    return "'" + str(text).replace("'", "''") + "'"


def render(version, files, release_date):
    """electron-builder's layout; strings quoted so YAML keeps them strings."""
    lines = [f"version: {quote(version)}", "files:"]
    for f in files:
        lines.append(f"  - url: {quote(f['url'])}")
        lines.append(f"    sha512: {quote(f['sha512'])}")
        lines.append(f"    size: {f['size']}")
    first = files[0]
    lines.append(f"path: {quote(first['url'])}")
    lines.append(f"sha512: {quote(first['sha512'])}")
    lines.append(f"releaseDate: {quote(release_date)}")
    return "\n".join(lines) + "\n"


def iso_now():
    now = datetime.datetime.now(datetime.timezone.utc)
    return now.strftime("%Y-%m-%dT%H:%M:%S.") + f"{now.microsecond // 1000:03d}Z"


def plan(names, v4):
    """{file name: [package names, in order]}."""
    x64_setup = need(names, "windows", "x64", ".exe", "Electron Hydra on Windows x64 runs it")
    rest = [n for n in names if n != x64_setup]
    out = {"latest.yml": [x64_setup] + rest}
    if "windows-arm64" in v4:
        setup = need(names, "windows", "arm64", ".exe", "latest-arm64.yml")
        zip_ = pick(names, "windows", "arm64", ".zip")
        out[V4_FILES["windows-arm64"]] = [setup] + ([zip_] if zip_ else [])
    if "linux" in v4:
        appimage = need(names, "linux", "x64", ".appimage", "latest-linux.yml")
        # The AppImage goes first because the first file is the legacy
        # top-level path/sha512, and to be safe. v4 finds it anyway:
        # electron-updater 6.6.2's findFile looks for ".AppImage" in a
        # lowercased name, which never matches, so its AppImageUpdater falls
        # back to the first file that isn't a .rpm, .deb or .pacman. Its
        # DebUpdater and RpmUpdater take the first .deb and .rpm. Without the
        # rpm, RpmUpdater's fallback (its "AppImage" exclusion has the same
        # casing bug) would hand the AppImage to dnf/zypper.
        deb = pick(names, "linux", "x64", ".deb")
        rpm = pick(names, "linux", "x64", ".rpm")
        out[V4_FILES["linux"]] = [appimage] + [n for n in (deb, rpm) if n]
    if "mac" in v4:
        zips = [n for n in names if platform_of(n) == "mac" and n.lower().endswith(".zip")]
        if not zips:
            raise Failure("no macOS zip (latest-mac.yml)")
        # x64 first: electron-updater on an Intel Mac drops the arm64 names,
        # on Apple silicon it prefers them
        zips.sort(key=lambda n: (arch_of(n) == "arm64", n))
        out[V4_FILES["mac"]] = zips
    for file_name, files in out.items():
        exes = [n for n in files if is_setup(n)]
        if exes and exes[0] != files[0]:
            raise Failure(f"{file_name}: the setup .exe must come first")
    return out


def write(version, packages, out_dir, v4, release_date=None):
    if not SEMVER.match(version):
        raise Failure(f"not a semver version: {version}")
    unknown = sorted(set(v4) - set(V4_FILES))
    if unknown:
        raise Failure(f"unknown --v4 target: {', '.join(unknown)} (expected {', '.join(V4_FILES)})")
    names = packages_in(packages)
    for name in names:
        if version not in name:
            raise Failure(f"{name} doesn't carry the version {version}")
    layout = plan(names, v4)
    release_date = release_date or iso_now()
    info = {}
    for name in names:
        path = os.path.join(packages, name)
        info[name] = {"url": name, "sha512": sha512_base64(path), "size": os.path.getsize(path)}
    os.makedirs(out_dir, exist_ok=True)
    written = []
    for file_name, files in layout.items():
        target = os.path.join(out_dir, file_name)
        with open(target, "w", encoding="utf-8", newline="\n") as f:
            f.write(render(version, [info[n] for n in files], release_date))
        written.append(target)
    return written


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--version", required=True)
    parser.add_argument("--packages", required=True, help="folder with the release's packages")
    parser.add_argument("--out", required=True, help="folder for the .yml files")
    parser.add_argument("--v4", default="", help="comma-separated: windows-arm64, linux, mac")
    parser.add_argument("--release-date", default=None)
    args = parser.parse_args(argv)
    v4 = [t.strip() for t in args.v4.split(",") if t.strip()]
    try:
        for path in write(args.version, args.packages, args.out, v4, args.release_date):
            print(path)
    except Failure as error:
        print(f"update_info.py: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
