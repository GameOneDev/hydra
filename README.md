<div align="center">

[<img src="resources/icon.png" width="144"/>](https://hydralauncher.gg)

  <h1 align="center">Hydra Launcher</h1>

  <p align="center">
    <strong>Hydra Launcher is a gaming platform created to be the single tool that you need in order to manage your gaming library, from PC games to the classics.</strong>
  </p>

[![build](https://img.shields.io/github/actions/workflow/status/GameOneDev/hydra/build.yml?branch=main)](https://github.com/GameOneDev/hydra/actions/workflows/build.yml)
[![release](https://img.shields.io/github/v/release/GameOneDev/hydra)](https://github.com/GameOneDev/hydra/releases)

![Hydra Launcher Home Page](docs/screenshot.png)

</div>

## About this fork

This is a fork of [hydralauncher/hydra](https://github.com/hydralauncher/hydra) that adds a **self-hosted cloud backend**. In upstream Hydra, cloud saves, achievement sync, souvenirs, custom game artwork and similar storage features are gated behind a paid Hydra Cloud subscription. This fork lets you point the launcher at your own server: [**GameOneDev/hydra-server**](https://github.com/GameOneDev/hydra-server).

You keep using your normal Hydra account. Sign-in, friends, the catalogue and everything else still go through the official servers; only the cloud-storage features are redirected to your server when you configure one. Leave the server unset and the launcher behaves exactly like upstream.

### Status: moving to Hydra 5 (the Rust rewrite)

Upstream rewrote the launcher in Rust for 5.0 ("Hydra Neo"), replacing the Electron app this fork's self-hosted layer was built on. That layer is being ported to the new code base on `main`, feature by feature, before any fork 5.x release:

- **Until a fork 5.x release is published, use the latest fork 4.4.x release** from [Releases](https://github.com/GameOneDev/hydra/releases). 4.4.x keeps every self-hosted feature, and its auto-updater stays on 4.4.x.
- A fork 5.x build replaces official Hydra 5 on the same machine (same data folder, `hydralauncher://` links and login item). Do not install both. On first start it imports your 4.x data, including the self-hosted server address.
- Deploy **hydra-server 5.0.2 or later before** moving to a fork 5.x build: it has the fixes 5.x depends on (Cloud Save uploads after a game's first version, download source deletes, emulation saves, souvenirs) and advertises them as `launcher-5`. Against an older server, a 5.x build keeps those features off and says in Settings that the server is too old for them.

### Connecting to your self-hosted server

1. Deploy [**GameOneDev/hydra-server**](https://github.com/GameOneDev/hydra-server) and note its URL (e.g. `https://hydra-cloud.example.com`). It must be reachable from the computer the launcher runs on.
2. In the launcher, open **Settings → Self-hosted server** (4.4.x: **Settings → Integrations → Self-hosted cloud storage**), paste the URL and save.
   Fork 5.x builds can also be set up from the server's homepage: open the server URL in a browser and press **Add to Hydra**. Its `hydralauncher://self-hosted?url=…` link opens that setting with the URL filled in and tests it. You still press Save; a link never changes the server by itself. (4.4.x doesn't handle the link: paste the URL as above.)
3. Each feature turns on only when your server says it has the endpoints for it (`GET /capabilities`), so a launcher newer than your server keeps the missing features off instead of failing mid-sync. Clear the field to switch back to official Hydra Cloud.

## Download

### Come2play squads

Fork 5.x builds work with Come2play, which finds games a group of friends can play together. **Play together** in the title bar starts or joins a squad: everyone swipes through games that fit the whole group, and the game you all like opens in Hydra. Big Picture has a couch mode for one screen and one controller. No account is needed; connecting your Come2play account adds your friends' invitations and your crews.

Come2play sees the name you join with, your votes and, only after you allow it, that you have the chosen game installed. It never gets your library or your Hydra account.

Fork builds: [GameOneDev/hydra releases](https://github.com/GameOneDev/hydra/releases). Official Hydra for Windows and Linux: [hydralauncher.gg](https://hydralauncher.gg).

## Features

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
- [Custom themes](https://hydralauncher.gg/docs/custom-themes) with a built-in editor and a theme store
- Available in more than 30 languages

## Build from source and contributing

Please refer to our documentation: [hydralauncher.gg/docs](https://hydralauncher.gg/docs/building-from-source)

Hydra doesn't accept outside pull requests. Issues are welcome; see [CONTRIBUTING.md](CONTRIBUTING.md). To report a vulnerability, see [SECURITY.md](SECURITY.md).

## Contributors

<a href="https://github.com/hydralauncher/hydra/graphs/contributors">
  <img src="https://contrib.rocks/image?repo=hydralauncher/hydra" />
</a>

## License

Hydra is licensed under the [Apache License 2.0 with the Commons Clause](LICENSE): you may use, change and share Hydra, but you may not sell it. Versions published before this license change stay under the MIT License. Some bundled components keep their own licenses; [NOTICE](NOTICE) lists them.
