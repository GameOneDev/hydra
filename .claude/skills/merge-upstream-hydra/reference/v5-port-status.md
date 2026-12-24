# Hydra 5 (Rust) port: status and what's left

Upstream rewrote the launcher in Rust (Hydra 5, `crates/*`, GPUI). The fork's
Electron self-hosted layer (v4.4.3) could not be text-merged and is being
re-implemented on top of v5. This file is the durable state of that work, for
the next session. Keep it current as steps land.

Branch: `claude/sleepy-ride-q0x9cg` in GameOneDev/hydra and GameOneDev/hydra-server.
Decisions made by the owner:
- Full parity before the first fork v5 release (save sharing is dropped).
- Platforms: Win x64 and Linux x64 (as upstream), plus macOS arm64/x64 and
  Windows ARM64.
- Merge v5 straight to main, but publish no fork v5 release until parity.
- Updater: a signed GitHub feed (the fork's own Ed25519 key).
- Fork v5 replaces official v5: same data dir, protocol and app id.

## Done (this branch)

| Commit | What |
| --- | --- |
| `46f98d668` | Merge commit: upstream main `c2e09483` (v5.0.1+53). Two parents; the tree is upstream's plus `.claude/` and README. |
| `d4cf42c51` | Fork CI: GitHub-hosted runners, no R2/Discord/AUR/web deploy, fork test step, `other-platforms` job (macOS arm64/x64, Windows ARM64, `continue-on-error`; since split into the `macos` and `windows-arm64` jobs), release.yml stops in the fork, `electron_cleanup` off unless `HYDRA_ELECTRON_CLEANUP=1` (release.yml's builds, beta and stable, set it; per-commit builds don't). |
| `4a2a6b676` | torrent-bridge-prebuilt.yml rebuilds only missing or stale triplets (5 legs). |
| `f515945f8` | Updater: `HYDRA_UPDATE_RELEASES_FEED` / `HYDRA_UPDATE_HEALTH_URL` build keys; the feed is never derived from the API URL; no health reports without the key. |
| `9a1640a9f` | Self-hosted core in `crates/hydra-core/src/self_hosted/` (url, probe, router, synthetic subscription, gate registry) and the `api.rs` hooks (route per request, a server 401 never signs out, `/profile/me` injection). |
| `aa566b6de` | Settings panel (`pages/settings/self_hosted.rs`) and title-bar status pill. Checked in the running app under Xvfb. |
| `d4514bddf` | Souvenirs, the own achievement list and the background upload stay official until ported (see below); a failed probe is retried after 15 s with backoff. |
| `613cb786a` | Removing one download source also sends its URL (the server keeps its own ids). |
| `fbadc5a24` | CI: macOS rpath on the app binary, the right-arch bridge dylib in Hydra.app, FFmpeg DLLs in the Windows ARM64 zip. |
| `23904ae75` | Removing the server strips the synthetic subscription from the stored user; `Session.has_real_subscription`. |
| `6838f26f9` | Settings form: test results tied to the URL, save errors reported correctly. |
| `0d00fe6e5` | Gates whose flow still runs on official Hydra use the real subscription (souvenirs, achievement compare/points, banner, avatar, custom-artwork reconcile, account display, title-bar mark); `subscription_gates.rs` lists each, `RealUntilPorted(cap)` for those a port switches back. |
| `669bfaf60` | Review fixes: Big Picture own-profile artwork on the synthetic subscription; artwork reconcile also off for real subscribers while a server is set (`library_sync::can_reconcile_custom_artwork`); stale test no longer sticks "Testing…"; a late injected `/profile/me` can't restore the synthetic after removal; backoff restarts per URL. |
| `dffcad4df` | The self-hosted log lines reach the log files (the logger drops non-`hydra*` targets); lines start with `self-hosted:`. |

hydra-server (`a033f70` and earlier): CS-01 stable snapshot id, CS-10 409 on a
stale commit, emulation `fileName` never null, download-source DELETE aliases
(`all`, `downloadSourceId`), souvenir shop repair, catalogue enrichment,
version 5.0.1. The server must be deployed before any fork v5 release.

## Routing (`self_hosted/router.rs`)

A request goes to the server only when its whole flow runs there, matched by
exact path shape:
- `Feature` (the server when one is set and offers it, else official):
  `/profile/cloud-saves/*` (`cloud-saves-v2`), `/profile/emulation-saves*`,
  `/profile/download-sources*`, `/profile/games/{shop}/{id}/artwork*`
  (`custom-artwork`).
- `ServerOnly` (refused, never sent to official, without a server that
  offers it; forcing official refuses them too): all-snapshots and snapshots
  by id (`cloud-saves-v2`), `/profile/games/artifacts*`
  (`cloud-saves-legacy`), `/profile/games/artwork[/{userId}]`, banner(s),
  hidden-games, playtime, stats and `/profile/achievements/{userId}`
  (`achievements`), members, game-links (`achievements-combined`),
  hd-screenshots (`screenshots-hd`).
- Dual writes and server-only reads of a path official also has go through
  `router::with_target(Target::SelfHosted, ..)`: the achievements mirror
  (`self_hosted/mirror.rs`), the souvenir host (`self_hosted/souvenirs.rs`,
  chosen in `route_request`), the banner presign (`self_hosted/banner.rs`).
- The gate for any new fork call is `self_hosted::offers(cap)` (UI),
  `offers_after_probe` (workers) or `offers_answering` (also skips a server
  whose last probe failed). `supports()` alone is true with no server.
- Server requests have their own `api_gate` slots (4, 2 background), so a
  slow server never holds official's.

Gate registry (`self_hosted/subscription_gates.rs`): `Real` (official-only
features), `RealOrServer(cap)` (the ported features), `RealUntilPorted` is no
longer used by any gate. After every upstream merge, check each new
subscription reader against it.

## Step 4: feature ports (done)

| Commit | What |
| --- | --- |
| `31325c4e3` | Foundation: ServerOnly router rows, `offers*`, capabilities kept through a failed re-probe, server `api_gate` slots, test harness (`HydraApi::for_tests`, `test_server`), `ServerChange` hooks, Rust e2e tests (`#[ignore]`). |
| `32c1c6ddb` | Download sources registered on official and re-keyed (replaced in the 5.0.4 merge, see below); hidden-games mirror and v4 migration; library/download-source resync on a server or feature change. |
| `ea88107a4` `59e624b5e` `78294be57` | Cloud saves: per-shop v2 features, emulation saves hidden without the feature, Cloud Save Manager (desktop Settings > Cloud saves: v2 snapshots and kept versions; v1 list, unpin, delete, restore with Ludusavi mapping), review fixes. |
| `b426db03c` | Custom artwork overlay: own library merge, others' profiles, Big Picture. |
| `5e4364241` `facdca243` | Banner on the server, `/profile/banners/{id}` fallback, same-server member badge, achievement sum from `/profile/stats/{id}`, review fixes. |
| `89f3357dd` `987436294` `3bad3a9dd` | Achievements: mirror worker (watcher sync, reset, Steam, Epic, game links), reset checkbox "Also delete souvenirs" (desktop and BP), server read-back of unlocks and images, combined fallback, >10 unlocks collapse to one notice, BP recent achievements, review fixes. |
| `b71dccf1a` `5389546fc` | Souvenirs: upload host (Server / Official / Hold / NoSubscription), list server-first, writes follow the listing host, visibility mirror, gates `RealOrServer("souvenirs")`, review fixes. |
| `0d2d52bfb` `b937703ac` | Playtime mirror (after official accepted, own thread, quit waits ≤ 2 s), untracked Steam/Epic time, 13-week heatmap; 1080p HD screenshot copies with a delete queue; review fixes. |
| `8624b4491` `8fcb1fc5d` | Sidebar pins the running game; online friends bar in the title bar (one `/profile/friends?take=50` only when the online count > 0). |
| `567f0999a` `371524ae1` `f647f1807` | Steam: v4 `launchThroughSteam` games get their executable at startup; unresolved ones keep a `steam://rungameid` fallback; one-click Steam import button (every OS); review fixes. |
| `72291c31f` | Steam playtime of marked games from `localconfig.vdf`; Hydra stops counting its own time for them when run from the Steam library. |
| `a6758ece1` `c6053d96a` | Big Picture self-hosted settings, a section at the end of the Integrations tab (status, URL via the virtual keyboard, test, save, check again, remove). |
| `f647f1807` | Review fixes: friends list tied to the session it was fetched for, friends bar room, BP section focus, Steam startup link waits for the catalogue only when needed. |
| `ef29250f2` | HD copy deletes go to the server the copy is on; `HydraApi` bumps the auth generation again after a sign-in/sign-out token swap. |

hydra-server (same branch): `DELETE /profile/games/achievements/{id}?removeSouvenirs=true`
deletes the game's souvenirs and their images; without the parameter v4
launchers keep today's behaviour.

### Fork edits in upstream files
Fork logic lives in fork-owned files (`crates/hydra-core/src/self_hosted/`,
`steam_import.rs`, `steam_local_playtime.rs`, `services/self_hosted.rs`,
`services/steam_import.rs`, `services/online_friends.rs`,
`online_friends_bar.rs`, `self_hosted_text.rs`, the settings/profile fork
views). Upstream files carry short hooks marked `// fork`. Regenerate the
list on every merge, and re-check each hook a conflict touched:

    git grep -n "// fork" -- crates

Files with hooks (count): crates/hydra-gpui/src/big_picture/pages/profile/mod.rs (15), crates/hydra-gpui/src/titlebar.rs (10), crates/hydra-gpui/src/big_picture/pages/settings/mod.rs (9), crates/hydra-gpui/src/main.rs (9), crates/hydra-gpui/src/pages/settings/mod.rs (9), crates/hydra-launch/src/watcher.rs (9), crates/hydra-core/src/api.rs (8), crates/hydra-gpui/src/pages/profile/mod.rs (8), crates/hydra-core/src/profile.rs (7), crates/hydra-gpui/src/big_picture/modals/game_settings/danger.rs (7), crates/hydra-gpui/src/services/steam_sync.rs (7), crates/hydra-core/src/library_sync.rs (6), crates/hydra-gpui/src/game/option_actions.rs (6), crates/hydra-gpui/src/big_picture/pages/settings/emulation/cloud_saves.rs (5), crates/hydra-core/src/lib.rs (4), crates/hydra-core/src/souvenir_worker/host.rs (4), crates/hydra-gpui/src/screenshots/mod.rs (4), crates/hydra-gpui/src/services/mod.rs (4), crates/hydra-core/src/achievements.rs (3), crates/hydra-core/src/library.rs (3), crates/hydra-gpui/src/app.rs (3), crates/hydra-gpui/src/emulation_saves/detail_view.rs (3), crates/hydra-gpui/src/pages/profile/hero.rs (3), crates/hydra-gpui/src/services/app_update.rs (3), crates/hydra-update/build.rs (3), crates/hydra-cloud-save/src/automatic.rs (2), crates/hydra-cloud-save/src/lib.rs (2), crates/hydra-core/src/download_sources/import.rs (2), crates/hydra-core/src/library_actions.rs (2), crates/hydra-gpui/src/big_picture/app.rs (2), crates/hydra-gpui/src/big_picture/layout/sidebar.rs (2), crates/hydra-gpui/src/big_picture/modals/game_settings/mod.rs (2), crates/hydra-gpui/src/data.rs (2), crates/hydra-gpui/src/emulation_saves/mod.rs (2), crates/hydra-gpui/src/game/assets.rs (2), crates/hydra-gpui/src/game/options.rs (2), crates/hydra-gpui/src/library.rs (2), crates/hydra-gpui/src/pages/profile/edit.rs (2), crates/hydra-gpui/src/pages/profile/souvenirs.rs (2), crates/hydra-gpui/src/pages/settings/sources.rs (2), crates/hydra-gpui/src/screenshots/removal.rs (2), crates/hydra-gpui/src/services/epic.rs (2), crates/hydra-gpui/src/shell.rs (2), crates/hydra-gpui/src/sidebar.rs (2), crates/hydra-gpui/src/web_profile/mod.rs (2), crates/hydra-update/src/lib.rs (2), crates/hydra-bp-data/src/library_page.rs (1), crates/hydra-cloud-save/src/custom_path_store.rs (1), crates/hydra-cloud-save/src/eligibility.rs (1), crates/hydra-cloud-save/src/sync.rs (1), crates/hydra-core/src/achievement_watcher.rs (1), crates/hydra-core/src/artwork.rs (1), crates/hydra-core/src/download_sources/mod.rs (1), crates/hydra-core/src/self_hosted/mod.rs (1), crates/hydra-core/src/support.rs (1), crates/hydra-core/src/test_mode.rs (1), crates/hydra-downloads/src/hosters/mod.rs (1), crates/hydra-emulators/src/ra_sync.rs (1), crates/hydra-emulators/src/rpcs3_session_config.rs (1), crates/hydra-emulators/src/souvenir_config.rs (1), crates/hydra-gpui/build.rs (1), crates/hydra-gpui/src/big_picture/modals/download_game/options.rs (1), crates/hydra-gpui/src/big_picture/nav/input.rs (1), crates/hydra-gpui/src/big_picture/pages/game/hero.rs (1), crates/hydra-gpui/src/big_picture/pages/game/local_sidebar.rs (1), crates/hydra-gpui/src/big_picture/pages/game/mod.rs (1), crates/hydra-gpui/src/big_picture/pages/game_achievements/mod.rs (1), crates/hydra-gpui/src/big_picture/pages/home/hero.rs (1), crates/hydra-gpui/src/big_picture/pages/settings/downloads.rs (1), crates/hydra-gpui/src/big_picture/pages/settings/emulation/memory_cards.rs (1), crates/hydra-gpui/src/big_picture/pages/settings/integrations.rs (1), crates/hydra-gpui/src/game/download_flow.rs (1), crates/hydra-gpui/src/game/hero.rs (1), crates/hydra-gpui/src/game/side_achievements.rs (1), crates/hydra-gpui/src/pages/achievements.rs (1), crates/hydra-gpui/src/pages/profile/rail.rs (1), crates/hydra-gpui/src/pages/recompilation/rom_sources.rs (1), crates/hydra-gpui/src/pages/settings/account.rs (1), crates/hydra-gpui/src/pages/settings/integrations_steam.rs (1), crates/hydra-gpui/src/screenshot_ui/manage.rs (1), crates/hydra-gpui/src/screenshot_ui/panel.rs (1), crates/hydra-gpui/src/screenshots/upload.rs (1), crates/hydra-gpui/src/services/achievements.rs (1), crates/hydra-gpui/src/services/game_menu.rs (1), crates/hydra-gpui/src/services/games.rs (1), crates/hydra-gpui/src/services/library_sync.rs (1), crates/hydra-gpui/src/services/prefs.rs (1), crates/hydra-gpui/src/services/realtime.rs (1), crates/hydra-gpui/src/services/steam_sessions.rs (1), crates/hydra-gpui/src/services/support.rs (1), crates/hydra-gpui/src/souvenir_capture.rs (1), crates/hydra-gpui/src/souvenir_sync.rs (1), crates/hydra-gpui/src/web_profile/backend.rs (1), crates/hydra-torrent/build.rs (1).

Hooks that change upstream behaviour (not only add a fork call):
- `hydra-core/src/api.rs` `sign_in` / `clear_session`: a second
  auth-generation bump after the token swap (a scope captured mid-swap is
  stale); also the per-request route, the server 401 that never signs out,
  the `/profile/me` injection.
- `hydra-core/src/library.rs` `is_installed` / `is_playable` count steam://
  fallback games; `load_library` clears the row's marker when Steam can't
  play the game.
- `hydra-core/src/library_actions.rs` `merge_play_time`: `keep_local` for
  Steam-managed games.
- `hydra-gpui/src/services/steam_sessions.rs` `on_open`: Hydra's playtime
  count off for Steam-managed games run from the Steam library.
- `hydra-launch/src/watcher.rs`: untracked time, the playtime mirror,
  the localconfig re-read on close, a 2 s cap on quit for server copies.
- `hydra-bp-data/src/library_page.rs` `is_playable`, BP sidebar and heroes,
  desktop sidebar `play_or_warn`: steam:// fallback games are playable; the
  BP home hero's label follows `is_playable` (a Classics game with a disc
  now says Launch, as its click already did).
- `hydra-core/src/download_sources/` (5.0.4): upstream keeps sources on the
  computer and no longer syncs them (`download_sources_changes.rs` is gone).
  With a server set the fork still does: `self_hosted/download_sources.rs`
  records each add and delete, sends them, then stores what the server lists
  and this computer lacks. Hooks: `add` (`mod.rs`), `from_account`
  (`import.rs`), `sync_with_server` (`services/download_sources.rs`), and the
  remove buttons of the desktop and Big Picture settings. Nothing about
  sources goes to official.
- `hydra-gpui/src/web_profile/mod.rs` `enabled` (5.0.4): the embedded
  official web profile is off while a server is set (the website can't show
  the server's banner, artwork, achievements or playtime) and on macOS
  (`backend/unsupported.rs` only lets it compile).
- `hydra-gpui/src/big_picture/pages/settings/mod.rs` (5.0.4): the
  Integrations tab stays when every debrid service is off, since the
  self-hosted section is in it.
- `hydra-gpui/src/titlebar.rs`: the friends bar (the search keeps
  upstream's 64 px minimum).

### The 5.0.4 merge
- Upstream rewrote its whole history before 5.0.4 (it purged the save-stats
  parsers and the archive passwords from every commit), so the fork's 5.0.3
  (`7b6420bda`) and today's `v5.0.3` tag are different commits and
  `git merge-base` found nothing. The merge used `7b6420bda` as the explicit
  base and the new `v5.0.4` as second parent, so later merges have a normal
  base again. If `git merge-base` is empty another time, do the same: match
  the fork's last upstream commit by its tree, not by tag.
- `api_surface.py` and `merge_integrity.py` still read the v4 TypeScript
  and don't work on v5. Compare by hand: the endpoint strings in `crates` at
  both tags, and each one-sided file with its side.
- Save stats now come from a closed library that packaging downloads
  (`tools/save-stats.json`, x64 Windows and Linux only). Without it the app
  runs and sends no save stats.
- The torrent bridge's C interface changed. `x64-linux` and
  `x64-windows-static` came with upstream; the fork's `arm64-osx`, `x64-osx`
  and `arm64-windows-static` must be rebuilt by
  `torrent-bridge-prebuilt.yml` before those platforms link.
- macOS can be type-checked on Linux: `cargo check --target
  aarch64-apple-darwin` with stub `cc`, `ar` and `xcrun`, and bindgen
  pointed at the Linux FFmpeg headers.

### Deliberate decisions (official requests stay as v5 sends them)
- Banner: the server's URL never goes to official; official's `PATCH /profile`
  is skipped when nothing else is left; a removal without a real
  subscription sends only the server's DELETE.
- Cloud Save Manager: server-only, shown only while a server is set.
- A non-subscriber's own unlocks are read back from the server (display
  only: kept out of the watcher's memory store, never uploaded to official).
- Epic mirror keeps v4's `externalId` names.
- Legacy (v1) backups: list, unpin, delete, restore. Creating and renaming
  them, and the legacy automatic sync, are dropped.
- Steam-managed (marked) games run from the Steam library don't count Hydra
  playtime (v4 never did); their session time still reaches the heatmap.
- Save sharing: dropped.
- Already in v5 (checked): cloud saves on by default (v2 sync), the silent
  first-merge achievement baseline, catalogue error logging.

### Accepted limits
- A real subscriber is Held (no souvenir upload) while their server is down.
- A souvenir sync sends two PUTs one after the other (official, then the
  server) under the watcher's request lock, each up to 20 s.
- A server that is down falls back to official's souvenir list.
- The signed-out public achievements path in `game/data.rs` is not hooked
  for the server read-back (signed in, it is).
- Playtime backlog lands on the day it is sent; the heatmap's levels are
  fixed, not scaled per user.
- HD copies made on other devices aren't deleted from this one. A copy's
  delete is queued for the server the copy is on (kept on the record) and
  goes when that server is set up again; a copy uploaded before the record
  kept its server is queued for the server set up at deletion time.
- Emulator watchers already running keep the tracking they started with
  when souvenirs appear.
- A lapsed subscriber with no server no longer sends the souvenir presign
  (official answered 403; same end state, paused).
- The Steam import refuses to start during a game scan, but a scan can
  still start during an import (the exclusion is one-way).
- steam:// fallback games aren't tracked by the process watcher (no
  executable); their Steam playtime refreshes at startup and after an
  import. Steam installs and uninstalls of marked games aren't watched live
  (`steam_install_watch` follows account-import games); the library row
  stops counting a game Steam no longer has at the next library load.
- A marked game Hydra already counted time for, with no resolvable
  executable, may show its earlier sessions twice (Hydra's + Steam's).
- A marked game's library row counts it installed while Steam has its
  manifest and folder (any state, an update included), while one of
  Steam's secondary libraries is unreachable (a drive not mounted), and
  never without Steam's own folder. A marked game whose executable Steam
  moved is linked again at the next startup or import.
- An HD copy whose server was switched while its save was out is deleted
  on the first server and made again on the new one (not unit-tested: the
  test state is per thread). Copies from before records kept their server
  go to the server set up when they're deleted; a block with no server set
  up leaves the copy for a later block or forget.
- The friends bar takes the room left beside the sidebar-wide brand, a
  260 px search and an estimate of the right side (440 px); with less than
  60 px it isn't drawn. The search keeps upstream's minimum, so the bar
  never widens the title bar.
- Banner removal without a real subscription: a lapsed subscriber's
  official banner may come back, if official still returns it.
- Saved achievement resets are retried at the mirror worker's start and on
  a server or feature change, not on another account's sign-in.
- Batch notes with the line-level detail: the review-fix commit messages
  above.

### Not done
- Dimming non-playable rows in the library (optional, H1).
- Big Picture has no title-bar status pill (desktop only); its status shows
  in the Integrations section.

## Step 5: updater and releases
- Wire `HYDRA_UPDATE_RELEASES_FEED`, `HYDRA_UPDATE_HEALTH_URL` and
  `HYDRA_UPDATE_PUBLIC_KEY` into build.yml. Fail the package step when a
  feed is set without a key.
- Feed: a static envelope `{stable,beta}` as an asset on a permanent
  `neo-feed` release, regenerated by release.yml. Artifacts go on GitHub
  releases created `--latest=false`, so v4 Electron users stay on v4.4.x.
- release.yml: manual dispatch with a tag input, packages for all five
  targets, `tools/release/manifest.py`. Re-enable `electron_cleanup` only in
  the parity release. (Done differently: release.yml publishes GitHub
  releases with latest.yml, and every release build, beta and stable, sets
  `HYDRA_ELECTRON_CLEANUP=1`.)
- macOS: package FFmpeg/dav1d into the app (today it links Homebrew's, so
  only a test build).

## Step 6: docs and skill
README fork section (setup, minimum server 5.0.1, warning about running both
installs, v4 users stay on v4.4.x). Rewrite this skill's `self-hosted-patch.md`
(the Rust hooks), `api_surface.py` (parse Rust `api.get/post(..)` paths and
the router table), `merge_integrity.py` (crate file classes).

## Parity checklist
Each item ends as ported, already in v5 (verified), or dropped with the
owner's OK.

- [x] Server setting, test, live switch
- [x] Status probe/monitor and title-bar pill (desktop)
- [x] Big Picture settings entry and status (Integrations section)
- [x] Routing and fail-closed capabilities
- [x] Synthetic subscription with real carve-outs (`self_hosted/subscription_gates.rs`)
- [x] Cloud saves v2 (+epic, +recompilation) and cloud-saves-by-default
- [x] Cloud Save Manager (v2 versions, restore a kept version, legacy list/delete/unpin/restore)
- [x] ~~Save sharing~~ (dropped)
- [x] Emulation saves (e2e round trip)
- [x] Download sources (delete fixed; re-registration on official)
- [x] Custom artwork (own, others, BP)
- [x] Banners
- [x] Hidden-games mirror and migration
- [x] Playtime mirror, untracked sessions, heatmap
- [x] Profile stats fill, same-server badge, BP profile server data
- [x] Achievements dual write, Steam and Epic mirrors, reset (+ souvenir checkbox)
- [x] Combined fallback and game-links
- [x] Souvenirs (gates, profile fallback, visibility)
- [x] Silent first-merge achievement baseline (in v5) and >10 unlock notification collapse (ported)
- [x] HD screenshots
- [x] Steam import, launch via Steam (steam:// fallback), Steam playtime
- [x] Online friends bar; running game pinned in the sidebar
- [x] Catalogue error logging (in v5)
- [ ] Updater to the fork's feed, including a Windows ARM64 channel (Step 5)
- [ ] Win ARM64 and macOS builds (CI job exists; never run)
- [ ] README (Step 6)

## Still owed from Steps 1 and 3
- The Rust e2e harness exists (`#[ignore]` tests in hydra-core,
  hydra-cloud-save, hydra-emulators: run with `HYDRA_E2E_SERVER` and
  `HYDRA_E2E_OFFICIAL` against hydra-server and
  `tests/e2e/stub-official-api.mjs`), but only against the stub: no v5
  launcher request has reached a real hydra-server with a real official
  token.
- `selfHostedCloudUrl` from a v4 install: v5's import copies the whole
  Electron database, so a URL kept in v4's user preferences comes along.
  Not checked with a real v4 database.

## Running CI for the first time
GitHub Actions is disabled on GameOneDev/hydra. Once the owner enables it:
dispatch `torrent-bridge-prebuilt.yml` on this branch first (it commits the
missing `arm64-osx`, `x64-osx` and `arm64-windows-static` bridges), then
`build.yml`. Until those prebuilts exist the macOS and Windows ARM64 jobs
fail in hydra-torrent's build script (they are `continue-on-error`).

## Open findings from the review of this branch (deferred)
- `self_hosted/mod.rs` `refresh()`: the URL check and the status write are not
  atomic with `apply_url`, so a stale probe can briefly show the old server's
  status (routing is safe).
- `hydra-torrent/build.rs` panics when the prebuilt is missing, which breaks
  `cargo check` on aarch64 Linux (no `arm64-linux` leg) and on Windows ARM64
  until its prebuilt is committed.

(Fixed in Step 4: the server's own `api_gate` slots, the own-profile
subscription readers, Big Picture settings.)

## Not verified (no runner or service here)
- GitHub Actions is disabled on GameOneDev/hydra: no CI run of this branch yet.
- macOS and Windows ARM64 builds; the macOS rpath and dylib fixes.
- Requests against the official API with a signed-in user (the contract is
  inferred from v5's code).
- The torrent bridge at runtime.
- The official API's real answers for the Step 4 flows (Steam/Epic merges,
  official reset semantics, URL normalisation of download sources); the e2e
  tests use a stub.
- On screen: the friends bar (the stub has no realtime WebSocket), a real
  Steam import (no Steam installed here), the Cloud Save Manager's v1
  restore on Windows, the reset checkbox (unit-tested only) and the
  heatmap (its server data has an e2e test, the view doesn't). Checked under Xvfb against a local hydra-server and the stub: the
  desktop and Big Picture self-hosted settings, the Cloud Save Manager
  (v2 and v1 rows), the Steam import button and its empty toast.
