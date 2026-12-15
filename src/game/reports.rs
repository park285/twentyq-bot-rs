use std::collections::BTreeMap;

use crate::command::Period;

#[derive(Default)]
pub struct CategoryTotals {
    pub games_completed: u32,
    pub surrenders: u32,
    pub questions_asked: u32,
    pub hints_used: u32,
}

pub enum PlayerReport {
    Unknown(String),
    NoGames(String),
    Missing,
    Recorded {
        nickname: String,
        games: u32,
        categories: BTreeMap<String, CategoryTotals>,
    },
}

pub struct PlayerActivity {
    pub sender: String,
    pub games: u32,
}

pub struct RoomReport {
    pub period: Period,
    pub games: u32,
    pub correct: u32,
    pub participants: u32,
    pub players: Vec<PlayerActivity>,
}

impl RoomReport {
    pub(crate) fn rank(&mut self, player: PlayerActivity) {
        const LIMIT: usize = 10;
        let position = self.players.partition_point(|other| {
            other.games > player.games
                || (other.games == player.games && other.sender <= player.sender)
        });
        if position < LIMIT {
            self.players.insert(position, player);
            self.players.truncate(LIMIT);
        }
    }
}
