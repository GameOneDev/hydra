#!/usr/bin/env bash
# Builds the Windows setup (tools/package/installer/hydra.nsi) from a release
# zip, offline: the setup carries the zip's Hydra folder as it is (signed, in
# a release), so a later self-update from the zip keeps the same files and
# shortcuts. Fork.
#
#   Hydra-<version>-windows-<arch>-portable.zip -> Hydra-<version>-windows-<arch>-setup.exe
#
# Needs makensis (apt-get install nsis) and unzip.
#
# Usage: tools/package/build-installer.sh <zip> <out folder>
set -euo pipefail

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
REPO=$(cd "$HERE/../.." && pwd)
zip=${1:?usage: build-installer.sh <zip> <out folder>}
out=${2:?usage: build-installer.sh <zip> <out folder>}
EXE="Hydra Neo.exe"

name=$(basename "$zip" .zip)
# Hydra-<version>[-<commit>]-windows-<arch>-portable
if ! [[ "$name" =~ -windows-(x64|arm64)-portable$ ]]; then
  echo "build-installer.sh: $name isn't a Windows zip (…-windows-x64-portable.zip or …-windows-arm64-portable.zip)" >&2
  exit 1
fi
arch=${BASH_REMATCH[1]}
version=$(tr -d '[:space:]' < "$REPO/VERSION")
if [[ "$name" != *"-$version-"* ]]; then
  echo "build-installer.sh: $name isn't version $version (VERSION)" >&2
  exit 1
fi
# four numbers for the version resource: X.Y.Z.0 for every build, so a
# pre-release never ranks above its release (5.0.3-beta.1 -> 5.0.3.0); the
# string ProductVersion carries the full version
numeric="${version%%[-+]*}.0"
if ! [[ "$numeric" =~ ^[0-9]+\.[0-9]+\.[0-9]+\.0$ ]]; then
  echo "build-installer.sh: VERSION $version isn't X.Y.Z[-pre]" >&2
  exit 1
fi

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
unzip -q "$zip" -d "$work/zip"
# the zip holds one folder, Hydra\ (package-windows.ps1)
app="$work/zip/Hydra"
if [ ! -f "$app/$EXE" ]; then
  echo "build-installer.sh: no Hydra/$EXE in $zip" >&2
  exit 1
fi

mkdir -p "$out"
out=$(cd "$out" && pwd)
setup="$out/${name%-portable}-setup.exe"
makensis -V2 -INPUTCHARSET UTF8 \
  "-DAPP_DIR=$app" "-DVERSION=$version" "-DVERSION_NUMERIC=$numeric" \
  "-DARCH=$arch" "-DOUT_FILE=$setup" "-DICON=$REPO/crates/hydra-gpui/resources/hydra.ico" \
  "$HERE/installer/hydra.nsi"
echo "$setup ($(du -m "$setup" | cut -f1) MB)"
