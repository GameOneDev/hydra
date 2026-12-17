//! Fork: the Steam playtime of games the Steam client manages (v4's
//! `launchThroughSteam`), read from Steam's own `localconfig.vdf`, a port
//! of v4's `getSteamPlaytimeMinutes` / `syncSteamPlaytimeForLibrary`.
//!
//! - Only games with the fork's marker ([`steam_import::is_marked`]) and no
//!   active Steam account import: with the import, official's value is the
//!   account's and wins. Games added with upstream's Scan are left alone.
//! - The value is kept on the record as v4 kept it
//!   (`steamPlayTimeInMilliseconds`, stamped `steamPlaytimeLastSyncedAt`),
//!   and a library merge keeps the larger of it and official's
//!   ([`keep_local`]). Both fields are local: no request sends them.
//! - Hydra doesn't count its own playtime for those games when they run
//!   from the Steam library ([`counts_hydra_playtime`]), as v4 never did
//!   (they had no executable); Steam's count is the one shown, and the
//!   session's time still reaches a self-hosted server's heatmap as
//!   untracked time.
//! - Read at startup, after an import, and 10 s and 30 s after such a game
//!   closes (Steam writes the file when the session ends). A game playing
//!   through `steam://` (no executable) isn't seen closing: its time is
//!   read at the next startup or import.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use hydra_db::{Db, keys};
use serde_json::{Map, Value, json};

use crate::steam_import;

type Obj = Map<String, Value>;

pub const SYNCED_AT: &str = "steamPlaytimeLastSyncedAt";
const PLAYTIME: &str = "steamPlayTimeInMilliseconds";
const MAX_DEPTH: usize = 64;
/// After a game closes: when Steam has written the session.
const REREADS: [Duration; 2] = [Duration::from_secs(10), Duration::from_secs(20)];

// ---- a text VDF ------------------------------------------------------------

/// A text KeyValues value: a string, or a block of pairs in file order.
#[derive(Clone, Debug, PartialEq)]
pub enum Vdf {
    Text(String),
    Block(Vec<(String, Vdf)>),
}

impl Vdf {
    /// The first value under `key` (any letter case).
    pub fn get(&self, key: &str) -> Option<&Vdf> {
        match self {
            Vdf::Block(pairs) => pairs
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(key))
                .map(|(_, v)| v),
            Vdf::Text(_) => None,
        }
    }

    /// [`Vdf::get`] along `path`.
    pub fn at(&self, path: &[&str]) -> Option<&Vdf> {
        path.iter().try_fold(self, |node, key| node.get(key))
    }

    pub fn text(&self) -> Option<&str> {
        match self {
            Vdf::Text(text) => Some(text),
            Vdf::Block(_) => None,
        }
    }
}

#[derive(Debug, PartialEq)]
enum Token {
    Text(String),
    Open,
    Close,
}

fn tokens(input: &str) -> Vec<Token> {
    let mut out = Vec::new();
    let mut chars = input.chars().peekable();
    while let Some(&c) = chars.peek() {
        match c {
            c if c.is_whitespace() => {
                chars.next();
            }
            '{' => {
                chars.next();
                out.push(Token::Open);
            }
            '}' => {
                chars.next();
                out.push(Token::Close);
            }
            '/' => {
                chars.next();
                if chars.peek() == Some(&'/') {
                    // a comment, to the end of the line
                    for c in chars.by_ref() {
                        if c == '\n' {
                            break;
                        }
                    }
                } else {
                    let mut word = String::from('/');
                    word.extend(chars.by_ref().take_while(|c| !c.is_whitespace()));
                    out.push(Token::Text(word));
                }
            }
            '[' => {
                // a platform condition (`[$WIN32]`): ignored
                for c in chars.by_ref() {
                    if c == ']' {
                        break;
                    }
                }
            }
            '"' => {
                chars.next();
                let mut text = String::new();
                while let Some(c) = chars.next() {
                    match c {
                        '"' => break,
                        '\\' => match chars.next() {
                            Some('n') => text.push('\n'),
                            Some('t') => text.push('\t'),
                            Some(other) => text.push(other),
                            None => break,
                        },
                        other => text.push(other),
                    }
                }
                out.push(Token::Text(text));
            }
            _ => {
                let mut word = String::new();
                while let Some(&c) = chars.peek() {
                    if c.is_whitespace() || matches!(c, '{' | '}' | '"') {
                        break;
                    }
                    word.push(c);
                    chars.next();
                }
                out.push(Token::Text(word));
            }
        }
    }
    out
}

/// Parses a text VDF (`"key" "value"` and `"key" { ... }`, comments and
/// escapes); `None` when it isn't one (or nests deeper than 64).
pub fn parse_text_vdf(input: &str) -> Option<Vdf> {
    let tokens = tokens(input);
    let mut at = 0;
    let root = block(&tokens, &mut at, 0)?;
    (at == tokens.len()).then_some(root)
}

fn block(tokens: &[Token], at: &mut usize, depth: usize) -> Option<Vdf> {
    if depth > MAX_DEPTH {
        return None;
    }
    let mut pairs = Vec::new();
    loop {
        match tokens.get(*at) {
            None => return (depth == 0).then_some(Vdf::Block(pairs)),
            Some(Token::Close) => {
                if depth == 0 {
                    return None;
                }
                *at += 1;
                return Some(Vdf::Block(pairs));
            }
            Some(Token::Open) => return None,
            Some(Token::Text(key)) => {
                *at += 1;
                let value = match tokens.get(*at)? {
                    Token::Text(value) => {
                        *at += 1;
                        Vdf::Text(value.clone())
                    }
                    Token::Open => {
                        *at += 1;
                        block(tokens, at, depth + 1)?
                    }
                    Token::Close => return None,
                };
                pairs.push((key.clone(), value));
            }
        }
    }
}

// ---- Steam's local playtime -------------------------------------------------

/// The minutes each app was played in one `localconfig.vdf` (more than 0).
pub fn minutes_in(localconfig: &Vdf) -> HashMap<String, u64> {
    let Some(Vdf::Block(apps)) =
        localconfig.at(&["UserLocalConfigStore", "Software", "Valve", "Steam", "apps"])
    else {
        return HashMap::new();
    };
    apps.iter()
        .filter(|(id, _)| steam_apps_id(id))
        .filter_map(|(id, app)| {
            let minutes = app.get("Playtime")?.text()?.trim().parse::<u64>().ok()?;
            (minutes > 0).then(|| (id.clone(), minutes))
        })
        .collect()
}

fn steam_apps_id(id: &str) -> bool {
    crate::steam_apps::is_valid_app_id(id)
}

/// The minutes each app was played on this computer: the most of any
/// Steam account that signed in here.
pub fn minutes_by_app(steam: &Path) -> HashMap<String, u64> {
    let mut minutes: HashMap<String, u64> = HashMap::new();
    for user in crate::steam_shortcuts::user_ids(steam) {
        let path = steam
            .join("userdata")
            .join(&user)
            .join("config")
            .join("localconfig.vdf");
        // the file can hold bytes that aren't UTF-8 (names, paths)
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        let Some(vdf) = parse_text_vdf(&String::from_utf8_lossy(&bytes)) else {
            log::warn!(target: "steam-playtime", "{} isn't a text VDF", path.display());
            continue;
        };
        for (app, played) in minutes_in(&vdf) {
            let best = minutes.entry(app).or_default();
            *best = (*best).max(played);
        }
    }
    minutes
}

fn flag(game: &Obj, key: &str) -> bool {
    game.get(key).and_then(Value::as_bool) == Some(true)
}

/// A game whose Steam playtime comes from this computer's Steam client:
/// the fork's marker, and no active Steam account import.
pub fn is_local_managed(game: &Obj) -> bool {
    steam_import::is_marked(game) && !flag(game, "hasActiveSteamImport")
}

/// Writes the minutes on the local-managed games whose value changed; the
/// number of games changed.
pub fn apply(db: &Db, minutes: &HashMap<String, u64>) -> usize {
    let games = db.entries::<Obj>(keys::GAMES).unwrap_or_default();
    let mut changed = 0;
    for (key, game) in games {
        if !is_local_managed(&game) {
            continue;
        }
        let Some(played) = game
            .get("objectId")
            .and_then(Value::as_str)
            .and_then(|id| minutes.get(id))
        else {
            continue;
        };
        let millis = (*played as f64) * 60_000.0;
        let current = game.get(PLAYTIME).and_then(Value::as_f64).unwrap_or(0.0);
        if current == millis && game.get(SYNCED_AT).is_some_and(|v| !v.is_null()) {
            continue;
        }
        let written = crate::library_actions::update_game_record(db, &key, |game| {
            if !is_local_managed(game) {
                return;
            }
            game.insert(PLAYTIME.into(), json!(millis));
            game.insert(SYNCED_AT.into(), json!(crate::library_actions::now_iso()));
        });
        if matches!(written, Ok(Some(_))) {
            changed += 1;
        }
    }
    changed
}

/// [`apply`] with this computer's Steam client (nothing without one).
pub fn apply_detected(db: &Db) -> usize {
    let Some(steam) = crate::steam_apps::steam_location() else {
        return 0;
    };
    let minutes = minutes_by_app(&steam);
    if minutes.is_empty() {
        return 0;
    }
    apply(db, &minutes)
}

/// The Steam playtime a library merge keeps: official's, or the larger of
/// it and this computer's for a local-managed game that has one (unless
/// official now has the account's import).
pub fn keep_local(local: &Obj, remote: &Value, steam: f64) -> f64 {
    let imported = remote.get("hasActiveSteamImport").and_then(Value::as_bool) == Some(true);
    if imported || !is_local_managed(local) || local.get(SYNCED_AT).is_none_or(Value::is_null) {
        return steam;
    }
    let local_steam = local.get(PLAYTIME).and_then(Value::as_f64).unwrap_or(0.0);
    steam.max(local_steam)
}

/// Whether Hydra counts its own playtime for a session (upstream's policy
/// in `count`): not for a local-managed game run from the Steam library,
/// unless the user turned tracking on. Never changes the Steam exit sync.
pub fn counts_hydra_playtime(
    count: bool,
    game: &Obj,
    is_steam_library_path: bool,
    enable_hydra_playtime_tracking: bool,
) -> bool {
    if is_local_managed(game) && is_steam_library_path && !enable_hydra_playtime_tracking {
        false
    } else {
        count
    }
}

type Listener = Arc<dyn Fn() + Send + Sync>;
static DB: OnceLock<Arc<Db>> = OnceLock::new();
static LISTENER: OnceLock<Listener> = OnceLock::new();
/// A re-read is waiting (one at a time).
/// (a re-read thread is waiting, a game closed while it waited)
static REREADING: Mutex<(bool, bool)> = Mutex::new((false, false));

/// The app's database, and what to call when a read changed the library.
pub fn install(db: Arc<Db>, on_change: impl Fn() + Send + Sync + 'static) {
    let _ = DB.set(db);
    let _ = LISTENER.set(Arc::new(on_change));
}

fn notify(changed: usize) {
    if changed > 0
        && let Some(listener) = LISTENER.get()
    {
        listener();
    }
}

/// [`apply_detected`] on this thread, telling the app when it changed the
/// library.
pub fn refresh() -> usize {
    let Some(db) = DB.get() else {
        return 0;
    };
    let changed = apply_detected(db);
    notify(changed);
    changed
}

/// A game closed (the process watcher): Steam's count of a local-managed
/// game is read again once Steam has written it.
pub fn on_game_closed(game: &Obj) {
    if !is_local_managed(game) || crate::test_mode::skip("Steam local playtime re-read") {
        return;
    }
    {
        let mut state = REREADING.lock().unwrap_or_else(|e| e.into_inner());
        if state.0 {
            // the waiting thread reads again, timed from this close
            state.1 = true;
            return;
        }
        *state = (true, false);
    }
    let spawned = std::thread::Builder::new()
        .name("steam-local-playtime".into())
        .spawn(|| {
            loop {
                for wait in REREADS {
                    std::thread::sleep(wait);
                    refresh();
                }
                let mut state = REREADING.lock().unwrap_or_else(|e| e.into_inner());
                if !std::mem::take(&mut state.1) {
                    state.0 = false;
                    break;
                }
            }
        });
    if let Err(error) = spawned {
        *REREADING.lock().unwrap_or_else(|e| e.into_inner()) = (false, false);
        log::warn!(target: "steam-playtime", "re-read: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOCALCONFIG: &str = r#"
"UserLocalConfigStore"
{
	// a comment
	"software"
	{
		"Valve"
		{
			"Steam"
			{
				"apps"
				{
					"620"
					{
						"LastPlayed"		"1700000000"
						"Playtime2wks"		"999"
						"Playtime"		"125"
						"cloud"
						{
							"last_sync_state"		"synchronized"
						}
					}
					"570"
					{
						"playtime"		"0"
					}
					"440"
					{
						"Playtime"		"abc"
					}
					"730"
					{
						"Playtime"		"30"
					}
				}
			}
		}
	}
	"friends" { "name" "He said \"hi\"\\" [$WIN32] }
}
"#;

    #[test]
    fn a_text_vdf_parses_with_comments_escapes_and_any_case() {
        let vdf = parse_text_vdf(LOCALCONFIG).expect("vdf");
        assert_eq!(
            vdf.at(&["userlocalconfigstore", "friends", "name"])
                .and_then(Vdf::text),
            Some("He said \"hi\"\\")
        );
        let minutes = minutes_in(&vdf);
        assert_eq!(minutes.get("620"), Some(&125), "not Playtime2wks");
        assert_eq!(minutes.get("730"), Some(&30));
        assert!(!minutes.contains_key("570") && !minutes.contains_key("440"));
        assert_eq!(parse_text_vdf("\"a\" { \"b\" \"c\""), None);
        assert_eq!(parse_text_vdf("\"a\" }"), None);
        let deep = "\"k\" {".repeat(MAX_DEPTH + 2) + &"}".repeat(MAX_DEPTH + 2);
        assert_eq!(parse_text_vdf(&deep), None);
    }

    #[test]
    fn every_steam_account_here_is_read_and_the_most_wins() {
        let dir = std::env::temp_dir().join(format!(
            "hydra-steam-local-playtime-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        for (user, played) in [("111", "125"), ("222", "300")] {
            let config = dir.join("userdata").join(user).join("config");
            std::fs::create_dir_all(&config).unwrap();
            let mut text = LOCALCONFIG.replace("\"125\"", &format!("\"{played}\""));
            if user == "222" {
                text = text.replace("\"30\"", "\"5\"");
            }
            // a byte that isn't UTF-8 doesn't lose the file
            let mut bytes = text.into_bytes();
            bytes.extend_from_slice(b"\n// \xff\xfe\n");
            std::fs::write(config.join("localconfig.vdf"), bytes).unwrap();
        }
        let minutes = minutes_by_app(&dir);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(minutes.get("620"), Some(&300));
        assert_eq!(minutes.get("730"), Some(&30));
    }

    fn game(object_id: &str, marked: bool, imported: bool) -> Obj {
        json!({
            "shop": "steam", "objectId": object_id, "title": "t",
            "launchThroughSteam": marked, "hasActiveSteamImport": imported,
        })
        .as_object()
        .unwrap()
        .clone()
    }

    #[test]
    fn only_marked_games_without_an_import_take_steams_count() {
        let db = crate::self_hosted::test_server::temp_db();
        db.put_in(keys::GAMES, "steam:620", &game("620", true, false))
            .unwrap();
        db.put_in(keys::GAMES, "steam:730", &game("730", false, false))
            .unwrap();
        db.put_in(keys::GAMES, "steam:440", &game("440", true, true))
            .unwrap();
        let minutes: HashMap<String, u64> = [("620", 125), ("730", 30), ("440", 10)]
            .into_iter()
            .map(|(id, m)| (id.to_string(), m))
            .collect();
        assert_eq!(apply(&db, &minutes), 1);
        let read = |key: &str| db.get_in::<Obj>(keys::GAMES, key).unwrap();
        assert_eq!(read("steam:620")[PLAYTIME], json!(125.0 * 60_000.0));
        assert!(read("steam:620")[SYNCED_AT].is_string());
        assert!(read("steam:730").get(PLAYTIME).is_none());
        assert!(read("steam:440").get(PLAYTIME).is_none());
        // unchanged: nothing written
        assert_eq!(apply(&db, &minutes), 0);
    }

    #[test]
    fn a_merge_keeps_the_local_count_until_the_account_imports() {
        let mut local = game("620", true, false);
        local.insert(PLAYTIME.into(), json!(7_500_000.0));
        // not stamped yet: official's
        assert_eq!(keep_local(&local, &json!({}), 0.0), 0.0);
        local.insert(SYNCED_AT.into(), json!("2026-01-01T00:00:00.000Z"));
        assert_eq!(keep_local(&local, &json!({}), 0.0), 7_500_000.0);
        assert_eq!(keep_local(&local, &json!({}), 9e6), 9e6);
        let imported = json!({ "hasActiveSteamImport": true });
        assert_eq!(keep_local(&local, &imported, 0.0), 0.0);
        let unmarked = game("620", false, false);
        assert_eq!(keep_local(&unmarked, &json!({}), 0.0), 0.0);
        // the hook in the merge
        let (_, steam, _) = crate::library_actions::merge_play_time(&local, &json!({}));
        assert_eq!(steam, 7_500_000.0);
    }

    #[test]
    fn hydra_stops_counting_only_a_local_managed_game_run_from_steam() {
        let marked = game("620", true, false);
        assert!(!counts_hydra_playtime(true, &marked, true, false));
        assert!(counts_hydra_playtime(true, &marked, true, true));
        assert!(counts_hydra_playtime(true, &marked, false, false));
        let scanned = game("620", false, false);
        assert!(counts_hydra_playtime(true, &scanned, true, false));
        let imported = game("620", true, true);
        assert!(!counts_hydra_playtime(false, &imported, true, false));
    }
}
