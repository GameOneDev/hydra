//! Fork: Big Picture's recent achievements from the self-hosted server for
//! a profile without a subscription (official compares achievements only
//! for subscribers), as v4's `fetchSelfHostedAchievementGroups`: the
//! server's unlocks joined with the public catalogue by name.

use serde_json::Value;

use super::sections::AchievementGroup;

/// The server offers the achievements it keeps (the own profile without a
/// real subscription, another user's without one).
pub fn wanted() -> bool {
    hydra_core::self_hosted::offers("achievements")
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// One game's group from the server's unlocks and the catalogue's
/// `definitions` (unknown names are left out; a hidden one keeps its
/// description only for the owner or with the preference on).
pub fn group(
    game: &hydra_core::self_hosted::profile::RecentGame,
    definitions: &[Value],
    own: bool,
    show_hidden: bool,
) -> Option<AchievementGroup> {
    let find = |name: &str| {
        definitions.iter().find(|d| {
            text(d, "name").eq_ignore_ascii_case(name)
                || text(d, "externalId").eq_ignore_ascii_case(name)
        })
    };
    let achievements: Vec<(String, String, String, i64)> = game
        .achievements
        .iter()
        .filter_map(|(name, time)| {
            let definition = find(name)?;
            // the catalogue's flag is a boolean or a number
            let hidden = match definition.get("hidden") {
                Some(Value::Bool(hidden)) => *hidden,
                Some(Value::Number(hidden)) => hidden.as_i64() == Some(1),
                _ => false,
            };
            let description = if hidden && !own && !show_hidden {
                String::new()
            } else {
                text(definition, "description").to_string()
            };
            let display = Some(text(definition, "displayName"))
                .filter(|d| !d.is_empty())
                .unwrap_or(name);
            Some((
                text(definition, "icon").to_string(),
                display.to_string(),
                description,
                *time,
            ))
        })
        .collect();
    if achievements.is_empty() {
        return None;
    }
    Some(AchievementGroup {
        shop: game.shop.clone(),
        object_id: game.object_id.clone(),
        title: game.title.clone(),
        icon: game.cover.clone(),
        unlocked: game.unlocked_count,
        total: definitions.len() as i64,
        new_count: achievements.len(),
        achievements: achievements.into_iter().take(2).collect(),
    })
}

/// The two newest groups (worker threads).
pub fn groups(
    api: &hydra_core::api::HydraApi,
    db: &hydra_db::Db,
    user: &str,
    own: bool,
    show_hidden: bool,
) -> Vec<AchievementGroup> {
    let Some(games) = hydra_core::self_hosted::profile::recent_achievements(api, user) else {
        return Vec::new();
    };
    // a catalogue read for each of the two newest games the server named,
    // only when its keys can be a catalogue path
    let plain = |part: &str| {
        part.chars().any(|c| c.is_ascii_alphanumeric())
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    games
        .iter()
        .filter(|game| plain(&game.shop) && plain(&game.object_id))
        .take(2)
        .filter_map(|game| {
            let definitions = hydra_core::achievement_store::game_achievement_data(
                api,
                db,
                hydra_core::achievement_store::memory(),
                &game.shop,
                &game.object_id,
                true,
            )
            .unwrap_or_default();
            group(game, &definitions, own, show_hidden)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use hydra_core::self_hosted::profile::RecentGame;
    use serde_json::json;

    #[test]
    fn the_servers_unlocks_take_the_catalogues_names_and_icons() {
        let game = RecentGame {
            shop: "steam".into(),
            object_id: "620".into(),
            title: "Portal 2".into(),
            cover: Some("https://c/620.jpg".into()),
            unlocked_count: 5,
            achievements: vec![
                ("ach_secret".into(), 300),
                ("ACH_A".into(), 200),
                ("UNKNOWN".into(), 100),
            ],
        };
        let definitions = vec![
            json!({"name": "ACH_A", "displayName": "First", "description": "Do it", "icon": "a.png"}),
            json!({"name": "ACH_SECRET", "displayName": "Secret", "description": "Spoiler",
                   "icon": "s.png", "hidden": 1}),
            json!({"name": "ACH_C"}),
        ];
        let viewer = group(&game, &definitions, false, false).unwrap();
        assert_eq!(viewer.total, 3);
        assert_eq!(viewer.unlocked, 5);
        assert_eq!(viewer.new_count, 2);
        assert_eq!(
            viewer.achievements,
            vec![
                ("s.png".into(), "Secret".into(), String::new(), 300),
                ("a.png".into(), "First".into(), "Do it".into(), 200),
            ]
        );
        let owner = group(&game, &definitions, true, false).unwrap();
        assert_eq!(owner.achievements[0].2, "Spoiler");
        assert!(group(&game, &[], false, false).is_none());
    }
}
