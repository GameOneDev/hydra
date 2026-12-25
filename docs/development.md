# Development

Notes for the people working on Hydra: how to build, run, test and release
it. The public build guide is at
[hydralauncher.gg/docs](https://hydralauncher.gg/docs/building-from-source).

Hydra is a game launcher: a Rust backend and a
[GPUI CE](https://crates.io/crates/gpui-ce) UI, one codebase for Windows and
Linux (macOS builds everything but the torrent bridge so far). It replaces
the Electron app, keeps the same account and data, and uses a fraction of
the memory.

The repository is one Cargo workspace: the crates, the assets and locales
they embed, the sidecar binaries, the build tools and the docs. Beside it,
[`web/`](../web/README.md) holds Hydra in the browser, a Vite + React app with
its own Node toolchain. Both apps draw the same interface and share the
locale files.

## Requirements

- Rust 1.85+ (edition 2024).
- CMake on Windows, to build the bundled SDL gamepad backend.
- FFmpeg 7 or 8 and dav1d, found through `pkg-config`.
  - Windows: vcpkg `ffmpeg[core,avcodec,avformat,swscale,swresample,network]` +
    `dav1d`, and LLVM (for FFmpeg's bindings); `tools/env-windows.ps1` puts
    them on the path.
  - Linux: see "Building on Linux" below.
  - macOS: `brew install ffmpeg pkg-config`.
- The API URLs and analytics settings at build time: copy [`.env.example`](../.env.example) to `.env`
  (gitignored) and fill it in, or set the variables in the environment.
  hydra-core, hydra-gpui and hydra-update read them when they compile, so
  rebuild them (`cargo clean -p hydra-core -p hydra-gpui -p hydra-update`)
  after changing them.

### Building on Linux

Ubuntu 24.04 packages (other distributions have the same libraries under
their own names):

```sh
sudo apt install build-essential pkg-config clang libclang-dev cmake ninja-build \
  nasm xz-utils curl ca-certificates patchelf libdav1d-dev zlib1g-dev libasound2-dev \
  libfontconfig1-dev libxkbcommon-dev \
  libwebkit2gtk-4.1-dev libgtk-3-dev libsoup-3.0-dev libdbus-1-dev libssl-dev \
  libpipewire-0.3-dev libudev-dev libva-dev libvdpau-dev
export HYDRA_FFMPEG_PREFIX="$HOME/.local/hydra-ffmpeg"
bash tools/package/build-ffmpeg-linux.sh
export PKG_CONFIG_PATH="$HYDRA_FFMPEG_PREFIX/lib/pkgconfig${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"
export LD_LIBRARY_PATH="$HYDRA_FFMPEG_PREFIX/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
cargo build -p hydra-gpui             # target/debug/hydra
```

`build-ffmpeg-linux.sh` builds FFmpeg 8.0.1 from its checksum-pinned source
into an empty prefix of its own; running it again does nothing until the
version or flags change. `libpipewire-0.3-dev` is for capturing Wayland
windows (`hydra-capture`'s `pipewire` feature). The libtorrent bridge is
prebuilt; `hydra-torrent`'s build script copies it next to the binary, so
ship it in the same folder as `hydra`. In WSL, build in a WSL folder, not
under `/mnt/c`.

### Building the fork on macOS (Apple Silicon)

Fork addition. The macOS builds of the torrent bridge
(`prebuilt/arm64-osx`, `prebuilt/x64-osx`) are committed, and the Metal
renderer builds against Hydra's patched gpui-ce
(`third_party/gpui-ce-apple`). Report what breaks.

Use the Apple Silicon Homebrew in `/opt/homebrew`. An Intel Homebrew in
`/usr/local` (left over from a migrated Intel Mac, or installed under
Rosetta) gives x86_64 FFmpeg and dav1d: the link then fails with
"found architecture 'x86_64', required architecture 'arm64'" and undefined
`_av_*` symbols. `which brew` must print `/opt/homebrew/bin/brew`.

```sh
xcode-select --install
# Apple Silicon Homebrew, if `which brew` isn't /opt/homebrew/bin/brew:
/bin/bash -c "$(curl -fsSL https://raw.githubusercontent.com/Homebrew/install/HEAD/install.sh)"
eval "$(/opt/homebrew/bin/brew shellenv)"   # and add this line to ~/.zprofile
brew install ffmpeg dav1d pkgconf ninja git
cp .env.example .env    # fill MAIN_VITE_API_URL, MAIN_VITE_AUTH_URL, MAIN_VITE_CHECKOUT_URL
HYDRA_USER_DATA=~/hydra-v5-test cargo run --release -p hydra-gpui
```

After switching Homebrew, run `cargo clean` once: the FFmpeg and dav1d
build scripts keep the library paths they found. The bridge only needs
rebuilding if `prebuilt/arm64-osx` goes stale (`brew install --cask
powershell`, then `pwsh crates/hydra-torrent/bridge/prebuilt.ps1 update`;
if vcpkg fails on OpenSSL or Boost, `brew install autoconf automake
libtool`).

For an app bundle: `zsh tools/bundle.sh`, then copy
`target/release/libhydra_torrent_bridge.dylib` into
`target/Hydra.app/Contents/MacOS/` and re-sign it with
`codesign --force --deep --sign - target/Hydra.app`. FFmpeg comes from
Homebrew, so this is a dev build, not a package to hand out.

`HYDRA_USER_DATA` keeps the test data apart: a fork 5.x build uses official
v5's data folder and imports the 4.x data on its first start. The
self-hosted features need hydra-server 5.0.2 or later (an older one
keeps cloud saves, emulation saves, download sources and souvenirs off:
see `self_hosted::compat`).

### Sidecars

Debug builds find these in the repository; packages carry them beside the
executable.

| Sidecar | Where | How to get it |
|---|---|---|
| 7-Zip (`7z.exe`/`7z.dll`, `7zzs`, `7zz`) and umu-run | `binaries/` | committed. `7z.exe` and `7z.dll` are the official 7-Zip x64 build (26.06), unchanged, so they are files Windows already knows; a rebuilt or modified copy is new to Smart App Control and may be blocked. Replace them only with another official build |
| The libtorrent bridge | `crates/hydra-torrent/bridge/prebuilt/` | committed; `bridge/prebuilt.ps1 update` rebuilds it (the "Torrent bridge prebuilts" workflow does on every platform) |
| Legendary (Epic) | `legendary/<win32\|linux>/x64/` | `python tools/package/prepare-legendary.py [--platform win32\|linux]` (downloads the pinned release, and on Linux its private Python and glibc, and checks their hashes; `package-windows.ps1` and `package-linux.sh` run it; the Linux bundle needs a Linux host for its symlinks), or point `HYDRA_LEGENDARY_DIR` at one |
| The Epic prerequisite runner (Linux) | `binaries/epic-prerequisite-runner/x64/` | `tools/package/build-epic-prerequisite-runner.sh` (rustup's `x86_64-pc-windows-gnu` target and mingw) |
| The save stats library (reads game saves for profile stats) | `binaries/save-stats/` | `python tools/save-stats.py fetch` (the version `tools/save-stats.json` pins; `fetch latest` for the newest, `use <file>` for a local build). A running debug build takes a new file the next time it reads saves. `python tools/save-stats.py pin` moves packages to the newest version |

Without the save stats library no save stats are sent.
Without Legendary the app runs; Epic says what is missing.
`HYDRA_DEV_PACKAGE_PROBE=1` logs where each sidecar resolves.

## Run

```sh
cargo run -p hydra-gpui                                   # target/debug/hydra
cargo run -p hydra-gpui -- --path /game/steam/1091500     # open a route
cargo run -p hydra-gpui -- --locale pt-BR --size 1440x900
tools/bundle.sh                                           # macOS .app (dev build)
tools/package/package-linux.sh                            # release AppImage, deb, rpm
```

Windows: `tools/package/package-windows.ps1` (release zip). Both strip the
build machine's paths and check the package for them.

On Windows, `. tools/env-windows.ps1` first; `--features console` keeps a
console for the logs.

Games launched by Hydra can show achievement and screenshot cards inside the game.
Alt+H opens or closes the diagnostic panel without taking input from the game.
The panel plots recent frame times and overlay draws per second.
If the game cannot draw the overlay, Hydra uses its regular notification path.
The browser cannot access the game's local rendering surface.

The in-game overlay is three libraries of its own: the hook DLL
(`hydra-overlay-hook`, Windows: DirectX 9 to 12 and OpenGL), the Vulkan layer
(`hydra-overlay-vulkan`, Windows and Linux) and the preloaded OpenGL library
(`hydra-overlay-gl`, Linux: GLX and EGL, also under Wine). Run
`cargo build --workspace` once so `hydra_overlay_hook.dll` and
`hydra_overlay_vulkan.dll` (`libhydra_overlay_vulkan.so` and
`libhydra_overlay_gl.so` on Linux) sit beside `target/debug/hydra`; without them
games launch without the overlay. 32-bit games need the 32-bit builds of the
same libraries: build them with `--target i686-pc-windows-msvc` (or
`i686-unknown-linux-gnu`) and copy them beside `hydra` with `32` at the end of
the name (`hydra_overlay_hook32.dll`, `libhydra_overlay_gl32.so`).
The Linux OpenGL library goes through `LD_PRELOAD`. Steam starts its own games,
so for native ones with the overlay on Hydra puts it in the game's launch
options (`localconfig.vdf`) and takes it out when the overlay is turned off or an
anti-cheat is found. Steam rewrites that file on exit, so Hydra waits for Steam
to close. Steam from Flatpak or Snap is left alone. Emulators and recompiled ports get the overlay too,
except emulators installed as a Flatpak, whose sandbox can't see it. Hydra copies the layer to a versioned folder of its data directory
(`%LOCALAPPDATA%\hydra-neo\overlay`, `~/.local/share/hydra-neo/overlay`) and
registers it for the current user: `hydra_overlay.json` (`hydra_overlay32.json` for 32-bit games) enables the layer when
`HYDRA_OVERLAY=1` (set for games Hydra launches directly) or when `SteamAppId`
matches a game Hydra is launching or tracking. `HYDRA_OVERLAY_DISABLE=1` turns
the layer off. To remove it, delete the `hydra_overlay.json` value under
`HKCU\Software\Khronos\Vulkan\ImplicitLayers` (Windows) or
`~/.local/share/vulkan/implicit_layer.d/hydra_overlay.json` (Linux). `tools/overlay-shaders.sh` regenerates the layer's SPIR-V from its GLSL.

Big Picture on Windows uses SDL's controller drivers and mapping database.
Set `SDL_GAMECONTROLLERCONFIG_FILE` to an SDL mapping file before launching
Hydra to add or override mappings for a device.

Arguments: `--path <route>`, `--locale <code>`, `--size WxH`, `--hidden`
(no visible window, for scripted runs), `--quit-after <seconds>`.

Optional environment:

| Variable | Effect |
|---|---|
| `HYDRA_USER_DATA` | The data folder (use a copy for tests, never someone's real data). |
| `HYDRA_MUTE=1` | No sound. |
| `HYDRA_SAVE_STATS_LIBRARY=<file>` | Debug builds load the save stats library from this path, and again when it changes. |
| `HYDRA_LIBRARY_SYNC_DRY_RUN`, `HYDRA_STEAM_SYNC_DRY_RUN`, `HYDRA_EPIC_DRY_RUN` | Keep the integrations' writes local. With `HYDRA_EPIC_DRY_RUN=1` and no Legendary, Epic's Connect still opens the Epic sign-in window and stops before `auth --code` and the link. |
| `HYDRA_CLOUD_SAVE_DRY_RUN=1` | Every cloud save network write (v2 uploads, restores, snapshot and data deletions; emulation save uploads, restores, renames and deletions) is logged and skipped. Use it in every UI test. |
| `HYDRA_TORRENT_DRY_RUN=1` | The torrent engine never starts: torrent requests are logged and answered like an idle engine, so nothing downloads, seeds or reaches trackers and the DHT. `HYDRA_LIBRARY_SYNC_DRY_RUN` turns it on too. |
| `HYDRA_SOUVENIR_DRY_RUN=1` | The grouped souvenir worker's upload reservation, picture upload and achievements PUT are answered locally and logged (`achievements.txt`), and every other souvenir write (delete, visibility, like, report) is skipped. `=<error code>` (e.g. `subscription/active-subscription-required`) makes the reservation fail with that code instead. `HYDRA_LIBRARY_SYNC_DRY_RUN` and `HYDRA_DEV_SOUVENIR_SYNC_MOCK` turn it on too. |
| `HYDRA_GAMIFICATION_MOCK=1` | The profile's Missions tab with sample progress and missions; its reads, claims and swaps are answered in memory (never the API), and the GAMIFICATION flag is on. |
| `HYDRA_STEAM_PATH=<folder>` | Use this folder as the Steam install (a fixture copy), so tests never read or write the real one. |
| `HYDRA_CHAT_MOCK=1` | Fake conversations in the chat window (nothing is sent). |
| `HYDRA_CLOUD_SAVE_MOCK=<state>` | Sample cloud save data, no network (see `src/cloud_save/ui.rs`). |
| `HYDRA_DEV_*` | Screens and states opened for checks (each is read where it applies; search `crates/` for the name). |
| `HYDRA_ANALYTICS_DEBUG=1` | Prints every analytics event instead of sending it, in any build. Nothing is stored. |
| `HYDRA_UPDATE_FEED_URL` | The folder holding the releases' `latest.yml` (default: `https://github.com/GameOneDev/hydra/releases/latest/download`; empty turns the updater off). With "Get updates early" the updater also reads the repository's pre-releases from the GitHub API. |
| `HYDRA_UPDATE_RELEASES_FEED` | A signed release feed the updater reads first (default: none); `off` turns it off. With `HYDRA_UPDATE_PUBLIC_KEY` and `HYDRA_UPDATE_INSTALL_DIR` (a fixture folder) it drives the whole update against a local feed. |

## Releasing

The **Release (Hydra)** workflow (`.github/workflows/release.yml`, run by
hand from GitHub Actions) ships the version in `VERSION` as a GitHub release
`v<version>` of this repository, which is where Hydra's updater looks. Bump
`VERSION` in a pull request first; the tag must not exist yet. It builds every
platform's package, signs the Windows zips, builds the Windows setups from
them (`tools/package/build-installer.sh`, NSIS) and writes `latest.yml`
(`tools/release/update_info.py`), then creates the release.

- **Beta:** set `VERSION` to a prerelease (`5.0.3-beta.1`), run the
  workflow from `main` with channel `beta`. It becomes a GitHub pre-release,
  never "Latest": only installs with "Get updates early" take it.
- **Stable:** set `VERSION` to a plain version (`5.0.3`), channel `stable`.
  It becomes the "Latest" release, which every install reads, Electron Hydra
  (v4) included.
- **v4-cleanup** (beta and stable, checked by default): Windows Hydra
  removes the Electron app it replaces (program, shortcuts, login item; not
  its data) a minute after it starts. Unchecked, both stay installed.
- **Draft** (checked by default): the release is created as a draft. Check
  its files, edit the notes, then press **Publish release** on GitHub; until
  then no updater sees it,. A stable draft gets "Set as the latest release"
  on that page, a beta keeps its pre-release mark. Running the workflow again
  for the same version replaces its draft. Unchecked, the release is
  published at once.
- **Electron Hydra checkboxes** (stable only, all checked by default): v4 on
  Windows x64 updates through `latest.yml` (it runs the x64 setup). Each box
  adds the file v4 reads elsewhere: `latest-arm64.yml` (Windows ARM64, runs
  the ARM64 setup), `latest-linux.yml` (the AppImage or the deb) and
  `latest-mac.yml` (v4 only offers the macOS zip). Uncheck one to keep those
  v4 installs where they are. `latest-linux.yml` lists the AppImage first
  (it is the legacy top-level `path`; v4's AppImage updater would find it
  anywhere, as its fallback skips .deb and .rpm files), then the deb and the
  rpm, which v4's deb and rpm installs take. The deb
  and the rpm replace v4's `hydralauncher` package when installed (the deb's
  `Conflicts`/`Replaces`, the rpm's `Obsoletes`), so a v4 deb or rpm install
  is moved to `hydra-neo` (in `/opt/hydra-neo`), not left beside it; v4
  can't restart itself afterwards (its program is gone), so Hydra starts
  the next time the user opens it.
- **Dry run:** builds and assembles everything, from any branch, without
  signing or releasing. The release's files (packages, setups, `.yml` files)
  stay as the run's `hydra-release-*` artifacts for two days, and the
  `.yml` files are in the run's summary. Use it before the first beta and
  after changing the packaging. Its Windows builds are release builds, so
  they remove an Electron Hydra install they start on (see below).
- **Notes:** the optional summary input becomes the release notes; edit them
  on GitHub afterwards for more.

Release files are named `Hydra-<version>-<platform>-<arch>.<ext>`
(`windows-x64-portable.zip`, `windows-x64-setup.exe`, `windows-arm64-portable.zip`,
`windows-arm64-setup.exe`, `linux-x86_64.AppImage`, `linux-amd64.deb`,
`linux-x86_64.rpm`, `macos-arm64.zip`, `macos-x64.zip`). The updater picks its file from
`latest.yml` by the platform and architecture words in the name (and the
kind: Windows installs take the zip, not the setup), so a rename must keep
them. Releases aren't signed; the updater checks each file's sha512 in
`latest.yml`.

The Windows setup installs per user, without administrator rights, to
`%LOCALAPPDATA%\Programs\Hydra Neo`, with Start menu and desktop shortcuts
and an "Installed apps" entry; Hydra updates that folder from the zip
afterwards. It takes Electron Hydra's update arguments (`/S`, `--updated`,
`--force-run`; `/D=` and `--package-file=` are ignored). Electron Hydra's
install on quit (`--updated /S`) then starts Hydra once, hidden in the tray,
so `electron_cleanup.rs` removes the Electron app with its taskbar pins and
login item (only in builds made with `HYDRA_ELECTRON_CLEANUP=1`, which
a release sets for both Windows builds while its "v4-cleanup" checkbox
is on, the default, beta and stable alike; per-commit builds don't, so the Electron app stays beside them and keeps starting from
its pins); a later `--updated /S`
run of the same version does nothing. The uninstaller removes only the
shortcuts that start this install.

**Code signing:** the `sign-windows` job code-signs both Windows zips with
the eSigner secrets (`ES_*`) of the `release` environment, before the setups
are built from them; without the secrets they ship unsigned, with a warning.
`tools/package/sign-windows.ps1` signs every program and library except
files signed by their maker and the public files in
`tools/package/public-binaries.json`, reusing signed copies of unchanged
files from a signing cache kept in GitHub's Actions cache, and stops before
signing more than 20 files. The setup programs themselves aren't signed.
Where the `release` environment has required reviewers, a release waits
for approval before signing and before publishing (**Review deployments**
in the run). Per-commit packages stay unsigned.

## Come2play (fork)

`MAIN_VITE_COME2PLAY_API_URL` is the site's address, without a trailing path.
CI takes it from the repository secret of the same name; a build without it
has no squads at all. It is not hidden from users: the built app contains it.
For local work, run the site (`pnpm dev`) and start Hydra with
`MAIN_VITE_COME2PLAY_API_URL=http://localhost:3000`: the variable also works at
run time, and plain `http` is accepted for this computer only. In test mode
Hydra talks to no other address, because a real squad has other people in it.

- `hydra-core/src/come2play.rs`: the client of the site's `/api/v1`
- `hydra-gpui/src/services/come2play.rs`: the one squad and account, polling
- `squad_panel.rs`, `pages/squad.rs`, `big_picture/pages/squad.rs`: the UI

## Validating work

1. **Never drive a visible window with real input** on a machine someone is
   using. Run with `--hidden`, or on Linux under a private X server
   (`Xvfb :93 -screen 0 1600x1000x24`, then `DISPLAY=:93 GDK_BACKEND=x11`
   with `WAYLAND_DISPLAY` unset), with `HYDRA_USER_DATA` on a data copy, and
   drive it with `xdotool`. Without `GDK_BACKEND=x11`, GTK opens on the
   Wayland desktop instead.
2. **Watch memory and frame time**: the `HYDRA_FRAME_STATS=1` and
   `GPUI_DAMAGE_STATS=1` counters.

## Layout

```
Cargo.toml                    workspace (shared dependency versions, profiles)
VERSION                       the app version (read by hydra-core, hydra-gpui, tools/package)
crates/hydra-gpui/            the app (binary `hydra`)
  src/main.rs                 startup, windows, arguments
  src/shell.rs                the main window: title bar, sidebar, routes, layers
  src/pages/                  the pages (catalogue, library, profile, settings, ...)
  src/game/                   the game page
  src/big_picture/            Big Picture mode
  src/components/             shared widgets (buttons, modals, menus, scroll area, ...)
  src/services/               API, realtime, notifications, integrations, ...
  assets/                     icons, images and fonts embedded in the binary
crates/hydra-core/            main-process logic (API client, library, achievements, ...)
crates/hydra-db/              local data in LevelDB (imports an Electron install's data)
crates/hydra-i18n/            the locale files with i18next semantics
crates/hydra-media/           image loader, video engine
crates/hydra-store/           Steam store client, Hydra API artwork, Steam HTML
crates/hydra-launch/          launching games, process watching
crates/hydra-downloads/, hydra-torrent/, hydra-archive/, hydra-cloud-save/,
hydra-emulators/, hydra-epic/, hydra-capture/
  (hydra-torrent/bridge/ is the C++ libtorrent bridge)
assets/                       the locales (shared with web/), Big Picture's
                              locales and sounds, emulation and cloud gift art
web/                          Hydra in the browser (Vite + React; web/README.md)
resources/                    the app and tray icons, sounds, Legendary's and umu's notices
about.toml, about.hbs         cargo-about's settings and template (the packages' Rust licenses)
binaries/                     sidecars (see "Sidecars")
epic-prerequisite-runner/     the Windows helper Epic prerequisites run through on Linux
packaging/                    the Linux desktop file, the macOS icon
tools/
  bundle.sh                   macOS .app bundle for local testing
  env-windows.ps1             Windows build environment (vcpkg, FFmpeg)
  package/                    release packages (Windows zip, AppImage, deb)
  run-hidden.ps1, window-shot.ps1   hidden test runs and window captures (Windows)
```

Icons in `crates/hydra-gpui/assets/icons/` are added by hand. Take the SVG
from Octicons, Phosphor or Lucide at the size it is drawn, keeping its
`width`, `height` and `viewBox`. Write every `currentColor` as `#ffffff`, and
give the root `<svg>` an `xmlns="http://www.w3.org/2000/svg"` and a
`fill="#ffffff"` when it has none (GPUI tints the alpha mask, so any opaque
color works). Save it as `<name>.svg`; Big Picture's Phosphor icons are
`bp-<name>.svg`, with `-bold` or `-fill` for the other weights.

## Conventions

- The UI thread only touches UI state. Network, disk and decoding run on
  workers; results come back through `ui_thread::spawn` / `ui_thread::invoke`.
- HTTP goes through reqwest with rustls and ring.
