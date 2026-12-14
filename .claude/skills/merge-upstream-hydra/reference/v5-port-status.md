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
| `d4cf42c51` | Fork CI: GitHub-hosted runners, no R2/Discord/AUR/web deploy, fork test step, `other-platforms` job (macOS arm64/x64, Windows ARM64, `continue-on-error`), release.yml stops in the fork, `electron_cleanup` off unless `HYDRA_ELECTRON_CLEANUP=1`. |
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

## Routing today (`self_hosted/router.rs`)

A request goes to the server only when its whole flow runs there:
- `/profile/cloud-saves/*` (capability `cloud-saves-v2`)
- `/profile/emulation-saves*`
- `/profile/download-sources*`
- `/profile/games/{shop}/{id}/artwork*` writes and `GET /profile/games/artwork`
- rows v5 doesn't call yet: banner(s), hidden-games, playtime, stats, members,
  game-links, hd-screenshots

Deliberately official until their port adds the mirrors:
- Souvenirs.
- `GET /users/{me}/games/achievements`. The server only learns of unlocks from
  `PUT /profile/games/achievements`, which must keep reaching official Hydra.
- `POST /presigned-urls/background-image`. Its URL is saved by official
  `PATCH /profile`.

The gates for these features use the real subscription for now
(`self_hosted/subscription_gates.rs`, `Needs::RealUntilPorted`): when a port
lands, switch its gates back to the synthetic subscription
(`Session.has_subscription`, `library_sync::has_active_subscription`,
`hydra_core::subscription::has_active_subscription`).

## Step 4: feature ports (one commit each, gated on the capability)

| Feature | Hook points in v5 | Capability |
| --- | --- | --- |
| Cloud saves v2 | `hydra-cloud-save/src/ctx.rs` gates follow the injected subscription plus per-shop capabilities (`-epic`, `-recompilation`); `enableCloudSavesByDefault`; settings snapshot manager (list, delete, restore a kept version) and legacy backups list/delete/restore | `cloud-saves-v2*` |
| Emulation saves | routed; gates `emulation_saves/mod.rs`, `memory_cards.rs`, BP `game_settings/mod.rs` | `emulation-saves` |
| Download sources | routed; re-register synced URLs on official `/download-sources` | `download-sources` |
| Custom artwork | overlay `GET /profile/games/artwork` (server) into the library merge (`hydra-core/src/library_sync.rs`, `CUSTOM_ASSETS`, `reconcile_custom_asset`). Until then the reconcile must not run on the synthetic subscription (an official null would overwrite server-only artwork). Others' artwork: `/artwork/{userId}`. | `custom-artwork` |
| Banners | route the background presign to the server without a real subscription; `PATCH /profile` retry without the banner; DELETE mirror; `/profile/banners/{id}` fallback in profile + BP | `banners` |
| Achievements | after the official `PUT /profile/games/achievements` (`achievement_watcher.rs` ~1715, `souvenir_worker/host.rs` `synchronize`), mirror to the server with `router::with_target(Target::SelfHosted, ..)` including `shop/objectId/hasActiveSteamImport`; reset mirror (`option_actions.rs` ~492); Steam/Epic mirrors; combined fallback (`achievements.rs` ~207) + `PUT /profile/game-links` | `achievements`, `achievements-combined` |
| Souvenirs | needs the achievements mirror first: the server's PUT claims the reservation. Then route presign/list/visibility to the server (own user only), the server copy carries the souvenir claim, the official copy drops it. Gates = real or (server and `souvenirs`). Paused records stamped with the synthetic expiry (2999) never auto-resume (`souvenir_worker/mod.rs` ~1113); stamp `None` or resume on the capability coming back. | `souvenirs` |
| Hidden games | mirror after `set_visibility` (`library_actions.rs` ~329); reconcile in the library merge honouring v4's `self-hosted-hidden-games-migration` sublevel | `hidden-games` |
| Playtime + heatmap | mirror POST after `watcher.rs` ~989 (+ untracked Steam/Epic sessions); 13-week heatmap on the profile | `playtime` |
| Profile stats / badge | fill `unlockedAchievementSum` from `/profile/stats/{id}`; same-server badge via `/profile/members/{id}` | none |
| HD screenshots | after `upload.rs` ~629 (STANDARD tier, no real subscription) upload the 1080p copy with backoff state; URL rewrite on screenshot GETs; visibility/delete mirror | `screenshots-hd` |
| Steam import | library action (`library.rs` ~1393) with `steam_apps.rs`; `launchThroughSteam` via `steam_protocol.rs`; Steam playtime from `localconfig.vdf` | none |
| Friends bar / sidebar | online friends bar in the title bar (`hydra_core::chat::ProfileFriends`); pin the running game in the sidebar | none |

## Step 5: updater and releases
- Wire `HYDRA_UPDATE_RELEASES_FEED`, `HYDRA_UPDATE_HEALTH_URL` and
  `HYDRA_UPDATE_PUBLIC_KEY` into build.yml. Fail the package step when a
  feed is set without a key.
- Feed: a static envelope `{stable,beta}` as an asset on a permanent
  `neo-feed` release, regenerated by release.yml. Artifacts go on GitHub
  releases created `--latest=false`, so v4 Electron users stay on v4.4.x.
- release.yml: manual dispatch with a tag input, packages for all five
  targets, `tools/release/manifest.py`. Re-enable `electron_cleanup` only in
  the parity release.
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
- [ ] Big Picture settings entry and status
- [x] Routing and fail-closed capabilities
- [x] Synthetic subscription with real carve-outs (`self_hosted/subscription_gates.rs`)
- [ ] Cloud saves v2 (+epic, +recompilation) and cloud-saves-by-default
- [ ] Cloud Save Manager (v2 versions, restore a kept version, legacy list/delete/restore)
- [x] ~~Save sharing~~ (dropped)
- [ ] Emulation saves (routed; gates to check end to end)
- [ ] Download sources (routed; delete fixed; re-registration to check)
- [ ] Custom artwork (own, others, BP)
- [ ] Banners
- [ ] Hidden-games mirror and migration
- [ ] Playtime mirror, untracked sessions, heatmap
- [ ] Profile stats fill, same-server badge, BP profile server data
- [ ] Achievements dual write, Steam and Epic mirrors, reset
- [ ] Combined fallback and game-links
- [ ] Souvenirs (gates, profile fallback, visibility)
- [ ] Silent first-merge achievement baseline and >10 unlock notification collapse (check v5)
- [ ] HD screenshots
- [ ] Steam import, launch via Steam, Steam playtime
- [ ] Online friends bar; running game pinned in the sidebar
- [ ] Catalogue error logging (check v5)
- [ ] Updater to the fork's feed, including a Windows ARM64 channel
- [ ] Win ARM64 and macOS builds (CI job exists; never run)
- [ ] README

## Still owed from Steps 1 and 3
- The Rust e2e harness (`tests/e2e/README.md` in hydra-server says so): no v5
  launcher request has reached a real hydra-server with a real official
  token. Cloud saves, emulation saves and download sources are routed but
  unproven end to end. Only the probe, the settings panel and the status
  pill were checked in the running app, against a local server.
- On a URL change the user is fetched again, but the library and the
  download sources are not re-synced.
- That the v5 import (`hydra-db/src/import.rs`) carries `selfHostedCloudUrl`
  over from a v4 install is assumed, not checked.
- hydra-server's README says the launcher mirrors
  `/profile/games/achievements` to both servers. v5 doesn't yet (Step 4).

## Running CI for the first time
GitHub Actions is disabled on GameOneDev/hydra. Once the owner enables it:
dispatch `torrent-bridge-prebuilt.yml` on this branch first (it commits the
missing `arm64-osx`, `x64-osx` and `arm64-windows-static` bridges), then
`build.yml`. Until those prebuilts exist the macOS and Windows ARM64 jobs
fail in hydra-torrent's build script (they are `continue-on-error`).

## Open findings from the review of this branch (deferred)
- `api.rs` `send()` and the three hand-rolled senders take the official
  `api_gate` slot for server-routed requests too: an unreachable server can
  hold official calls for up to 20 s each. Fix: no official slot (or a
  separate one) for `Route::SelfHosted`, a short connect timeout, and
  `refresh_soon()` on a network error from the server.
- `self_hosted/mod.rs` `refresh()`: the URL check and the status write are not
  atomic with `apply_url`, so a stale probe can briefly show the old server's
  status (routing is safe).
- Own profile (`pages/profile/mod.rs` `subscribed()`, `souvenirs.rs` ~946/1049,
  `library.rs` ~361/404/986) reads official `/users/{me}.hasActiveSubscription`,
  which the synthetic subscription never reaches; Big Picture's own profile
  uses the session. Decide with the souvenirs/achievements port.
- `hydra-torrent/build.rs` panics when the prebuilt is missing, which breaks
  `cargo check` on aarch64 Linux (no `arm64-linux` leg) and on Windows ARM64
  until its prebuilt is committed.
- Big Picture has no self-hosted settings or status.

## Not verified (no runner or service here)
- GitHub Actions is disabled on GameOneDev/hydra: no CI run of this branch yet.
- macOS and Windows ARM64 builds; the macOS rpath and dylib fixes.
- Requests against the official API with a signed-in user (the contract is
  inferred from v5's code).
- The torrent bridge at runtime.
