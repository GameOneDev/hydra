//! Fork: a batch of more than [`MAX_INDIVIDUAL_NOTIFICATIONS`] unlocks is
//! announced as one combined notice instead of a card each (v4's
//! `achievement-unlock-notifications.ts`), so a first sync of an old save,
//! or a replayed batch, doesn't queue dozens of cards.

use crate::achievement_watcher::UnlockNotice;

pub const MAX_INDIVIDUAL_NOTIFICATIONS: usize = 10;

/// The number of unlocks when `notice` is announced as one combined notice.
pub fn collapsed(notice: &UnlockNotice) -> Option<usize> {
    let count = notice.achievements.len();
    (count > MAX_INDIVIDUAL_NOTIFICATIONS).then_some(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notice(count: usize) -> UnlockNotice {
        UnlockNotice {
            game_title: "Game".into(),
            game_icon: None,
            achievements: (0..count)
                .map(|i| crate::achievement_watcher::NotificationInfo {
                    title: format!("A{i}"),
                    ..Default::default()
                })
                .collect(),
            unlocked_count: count,
            total_count: 50,
        }
    }

    #[test]
    fn more_than_ten_unlocks_are_one_notice() {
        assert_eq!(collapsed(&notice(0)), None);
        assert_eq!(collapsed(&notice(10)), None);
        assert_eq!(collapsed(&notice(11)), Some(11));
    }
}
