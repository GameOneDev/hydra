//! Fork: the running game pinned to the top of the sidebar (v4's
//! `pinRunningGame`), ahead of favorites. The order follows the process
//! watcher: the sidebar orders again when a game starts or stops.

use std::cell::RefCell;
use std::collections::HashSet;

use hydra_core::library::Presentation;

/// Moves the first group that is running (itself, or one of its members)
/// to the top; the rest keep their order.
pub fn pin_running(groups: &mut Vec<Presentation>, running: &HashSet<String>) {
    if running.is_empty() {
        return;
    }
    let is_running = |group: &Presentation| {
        running.contains(group.game.id())
            || group
                .members
                .iter()
                .any(|member| running.contains(member.id()))
    };
    if let Some(index) = groups.iter().position(is_running)
        && index > 0
    {
        let group = groups.remove(index);
        groups.insert(0, group);
    }
}

/// [`pin_running`] with the games running now.
pub fn pin(groups: &mut Vec<Presentation>) {
    let running: HashSet<String> = crate::services::games::running_keys().into_iter().collect();
    pin_running(groups, &running);
}

thread_local! {
    static LAST: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
}

/// The running set changed since the last call (the sidebar orders again).
pub fn running_changed(running: &HashSet<String>) -> bool {
    LAST.with(|last| {
        let mut last = last.borrow_mut();
        if *last == *running {
            false
        } else {
            *last = running.clone();
            true
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use hydra_core::library::LibraryGame;
    use serde_json::json;

    fn group(id: &str, favorite: bool, members: &[&str]) -> Presentation {
        let game = |id: &str| {
            let value = json!({ "id": id, "favorite": favorite });
            LibraryGame(std::sync::Arc::new(value.as_object().cloned().unwrap()))
        };
        Presentation {
            game: game(id),
            members: members.iter().map(|m| game(m)).collect(),
            operational: 0,
            catalogue_shop: String::new(),
            catalogue_object_id: String::new(),
        }
    }

    fn ids(groups: &[Presentation]) -> Vec<&str> {
        groups.iter().map(|g| g.game.id()).collect()
    }

    #[test]
    fn the_running_game_goes_first_ahead_of_favorites() {
        let mut groups = vec![
            group("steam:1", true, &[]),
            group("steam:2", false, &[]),
            group("steam:3", false, &["epic:3"]),
        ];
        pin_running(&mut groups, &HashSet::from(["steam:2".to_string()]));
        assert_eq!(ids(&groups), ["steam:2", "steam:1", "steam:3"]);
        // a running member pins its group
        pin_running(&mut groups, &HashSet::from(["epic:3".to_string()]));
        assert_eq!(ids(&groups), ["steam:3", "steam:2", "steam:1"]);
        // nothing running, or already first: unchanged
        pin_running(&mut groups, &HashSet::new());
        pin_running(&mut groups, &HashSet::from(["steam:3".to_string()]));
        assert_eq!(ids(&groups), ["steam:3", "steam:2", "steam:1"]);
    }

    #[test]
    fn a_change_of_the_running_set_is_seen_once() {
        let running = HashSet::from(["steam:9".to_string()]);
        assert!(running_changed(&running));
        assert!(!running_changed(&running));
        assert!(running_changed(&HashSet::new()));
    }
}
