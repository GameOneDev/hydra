<div align="center">

[<img src="https://raw.githubusercontent.com/hydralauncher/hydra/refs/heads/main/resources/icon.png" width="144"/>](https://help.hydralauncher.gg)

  <h1 align="center">Hydra Launcher</h1>

  <p align="center">
    <strong>An open-source gaming platform to manage your whole game library</strong>
  </p>

[![build](https://img.shields.io/github/actions/workflow/status/GameOneDev/hydra/build.yml)](https://github.com/GameOneDev/hydra/actions)
[![release](https://img.shields.io/github/package-json/v/GameOneDev/hydra)](https://github.com/GameOneDev/hydra/releases)

![Hydra Launcher Home Page](./docs/screenshot.png)

</div>

## About this fork

This is a fork of [hydralauncher/hydra](https://github.com/hydralauncher/hydra) that adds a **self-hosted cloud backend**. In upstream Hydra, features like cloud saves, achievement sync and custom game artwork are gated behind a paid Hydra Cloud subscription. This fork lets you point the launcher at your own server — [**GameOneDev/hydra-server**](https://github.com/GameOneDev/hydra-server).

You keep using your normal Hydra account. Login, friends, the catalogue and everything else still go through the official servers — only the cloud-storage features are redirected to your own server when you configure one. Leave the server field empty and the launcher behaves exactly like upstream (using the official Hydra Cloud subscription).

## What this fork adds

- **🖥️ Self-hosted cloud storage** — point Hydra at your own [`hydra-server`](https://github.com/GameOneDev/hydra-server) instance from **Settings → Integrations → Self-hosted cloud storage**.
- **☁️ Self-hosted cloud saves** — back up and restore game saves to your own server instead of Hydra Cloud, including the Epic Games, RetroArch and RPCS3 saves and save states upstream syncs through Cloud Save V2.
- **🏆 Self-hosted achievement sync** — unlock and sync achievements without a subscription. Achievement names are matched case-insensitively and kept even for games that are no longer in your library. Unlocks imported by the Steam integration are mirrored to your server too, since Steam uploads them through endpoints only official Hydra serves.
- **🖼️ Custom game images** — read and share your own covers, icons, logos and banners from your server, just like Hydra Cloud does for subscribers. Custom images are visible to anyone who views your profile.
- **📸 Self-hosted achievement souvenirs** — the screenshot Hydra takes when an achievement pops is stored on your server and shown on your profile, with per-souvenir privacy, likes and reports. Achievement names, icons and points are joined from the public catalogue, since your server only stores the picture.
- **🔄 Download-source sync** — keep your download sources synced through your own server.

## Connecting to your self-hosted server

1. Deploy [**GameOneDev/hydra-server**](https://github.com/GameOneDev/hydra-server) and note its URL (e.g. `https://hydra-cloud.example.com`).
2. In the launcher, open **Settings → Integrations → Self-hosted cloud storage**.
3. Paste your server URL (`http://` or `https://`) and save.
4. That's it — cloud saves, achievements, souvenirs, custom artwork and download-source sync now route to your server. Clear the field at any time to switch back to the official Hydra Cloud subscription.

Each feature is enabled only when your server says it has the endpoints for it (`GET /capabilities`), so a launcher newer than your server keeps the missing features off instead of failing mid-sync. Souvenirs need hydra-server 4.1.2 or later. A profile's achievement total follows the platform tab you pick with hydra-server 4.1.4 or later; older servers answer for the whole library, whichever tab is open. Emulator save states need hydra-server 4.1.6 or later to restore with the emulator and core they were made with. Epic Games saves sync through your server with hydra-server 4.2.0 or later; Epic's own cloud saves, Epic achievements and linked Steam/Epic achievement totals always come from Epic and the official servers.

Hiding games is upstream's own feature since 4.1.6 (**Conceal** and **Hide**, kept on the official servers). Games hidden with this fork's earlier hide are moved over once per account, as both concealed and hidden from others, and your server's hidden list follows upstream's from then on, so a hidden game stays out of the stats, achievements, artwork and playtime other members see there.

## Features (from upstream Hydra)

### Library

- Add games you own, or any executable as a custom game, and organize them with collections, favorites and pins
- Import your Steam library, playtime and achievements by connecting your Steam account
- Link your Epic Games account to import, install and launch your Epic library
- Scan your drives for games that are already installed
- Track playtime for everything you launch through Hydra
- Customize covers, heroes, logos and icons, or pick artwork from SteamGridDB
- Create desktop and Steam shortcuts for any game

### Catalogue

- Navigate through a rich catalogue with a powerful suggestion algorithm
- Discover new games that you haven't played before
- Read and write reviews, unlocked once you have played a game for a while
- See ProtonDB ratings on Linux before you install

### Downloads

- Built-in download manager with a queue, pause and resume, seeding control and automatic extraction
- Debrid service support for faster downloads

### Hydra Classics

- Point Hydra at your ROM folders and get a matched library with covers, metadata and one-click play
- Works with DuckStation, PCSX2, RPCS3, shadPS4, PPSSPP, Dolphin and RetroArch, and can find or install them for you
- Recomps: install community recompiled classics that run natively on PC, then point Hydra to your ROM and play

### Achievements

- Unlock achievements with in-game notifications and a custom unlock sound
- Steam and Epic achievements merged into a single list per game
- RetroAchievements integration for classic games, plus trophy tracking in RPCS3 and shadPS4

### Hydra Cloud

- Save your game progress in the cloud, with automatic sync and conflict resolution
- Cloud saves for emulator games, memory cards included
- Save your achievements on the cloud, then show and compare them with other users
- Souvenirs: a screenshot saved at the moment an achievement unlocks
- Animated profile pictures and banners

### Social

- Have a nice profile that shows what you are playing to your friends, with visibility controls
- Add friends by friend code and chat with them without leaving the launcher
- Capture screenshots with a hotkey or your gamepad, then share them on your profile
- Climb the leaderboards for playtime, achievements, sessions and more

### Everything else

- Big Picture mode for controller-first play on the TV or a handheld
- Decky Loader plugin for Steam Deck
- Run Windows games on Linux through Proton and UMU, with per-game Proton versions, Wine prefixes, Winetricks, GameMode and MangoHud
- Custom themes with a built-in editor and a theme store
- Available in more than 30 languages

## Build from source and contributing

Please, refer to our Documentation pages: [docs.hydralauncher.gg](https://docs.hydralauncher.gg/knowledge)

Official builds are published for Windows and Linux only. There are no official macOS builds for now.

### Local development requirements

- Node.js + Yarn
- Rust toolchain (for `hydra-native`)
- Git and a C++ toolchain (Visual Studio C++ Build Tools on Windows, GCC/Clang on Linux). The native build obtains CMake and CTest automatically through vcpkg.

Install dependencies with `yarn`. After install, `postinstall` builds the Rust native addon automatically (`hydra-native/hydra-native.node`).

The native build includes a Rust wrapper around pinned libtorrent. Torrenting no longer needs Python, in development or in a packaged build.

### Environment variables

Copy `.env.example` to `.env` and fill in the values you need. The self-hosted server URL is configured at runtime in the app's settings, not through environment variables.

## Related projects

- [**GameOneDev/hydra-server**](https://github.com/GameOneDev/hydra-server) — the self-hosted backend this fork talks to.
- [**hydralauncher/hydra**](https://github.com/hydralauncher/hydra) — the upstream launcher.

On Windows (x64 and ARM64), macOS (Apple Silicon and Intel) and Linux x64, the libtorrent bridge comes prebuilt from `native/torrent-bridge/prebuilt`, so installs skip compiling libtorrent through vcpkg. Other platforms build it from source. When a branch push changes `native/torrent-bridge` or `scripts/build-torrent-bridge.cjs`, the "Torrent bridge prebuilts" workflow rebuilds the binaries and commits them to that branch; until then, installs build the bridge from source. Set `HYDRA_TORRENT_BRIDGE_FROM_SOURCE=1` to always build it from source.

## Contributors

<a href="https://github.com/hydralauncher/hydra/graphs/contributors">
  <img src="https://contrib.rocks/image?repo=hydralauncher/hydra" />
</a>

## License

Hydra is licensed under the [MIT License](LICENSE).
