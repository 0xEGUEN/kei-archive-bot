pub mod bomb;
pub mod music_quiz;
pub mod scramble;
pub mod trivia;

use std::{
    collections::HashMap,
    fs,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use serde_json::{json, Value};

use crate::config::atomic_write_file;

pub const GAMES_FILE: &str = ".bin/games.json";
const SESSION_TTL_SECS: u64 = 10 * 60;
const MAX_ACTIVE_SESSIONS: usize = 64;
const MAX_PLAYERS_PER_GUILD: usize = 200;

static RNG_SEQ: AtomicU64 = AtomicU64::new(0x9e37_79b9_7f4a_7c15);

/// Fast splitmix64 PRNG seeded from monotonic counter + wall-clock nanoseconds.
pub fn rand_u64() -> u64 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x517c_c1b7_2722_0a95);
    let prev = RNG_SEQ.fetch_add(0x9e37_79b9_7f4a_7c15, Ordering::Relaxed);
    let mut z = prev.wrapping_add(nanos).wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

pub fn rand_range(min: u64, max_inclusive: u64) -> u64 {
    if max_inclusive <= min {
        return min;
    }
    let span = max_inclusive - min + 1;
    min + (rand_u64() % span)
}

pub fn shuffle_slice<T>(slice: &mut [T]) {
    let len = slice.len();
    if len <= 1 {
        return;
    }
    for i in (1..len).rev() {
        let j = (rand_u64() as usize) % (i + 1);
        slice.swap(i, j);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GameKind {
    Trivia,
    Bomb,
    MusicQuiz,
    Scramble,
}

#[derive(Clone, Debug)]
pub struct PlayerStats {
    pub user_id: u64,
    pub username: String,
    pub points: u64,
    pub wins: u64,
    pub losses: u64,
    pub streak: u64,
    pub best_streak: u64,
    pub trivia_wins: u64,
    pub bomb_wins: u64,
    pub music_wins: u64,
    pub scramble_wins: u64,
}

impl PlayerStats {
    fn new(user_id: u64, username: &str) -> Self {
        Self {
            user_id,
            username: username.chars().take(40).collect(),
            points: 0,
            wins: 0,
            losses: 0,
            streak: 0,
            best_streak: 0,
            trivia_wins: 0,
            bomb_wins: 0,
            music_wins: 0,
            scramble_wins: 0,
        }
    }
}

#[derive(Clone, Debug)]
pub enum ActiveGame {
    Trivia(trivia::TriviaRound),
    Bomb(bomb::BombRound),
    Scramble(scramble::ScrambleRound),
    MusicQuiz(music_quiz::MusicQuizRound),
}

#[derive(Clone, Debug)]
pub struct GameSession {
    pub id: u64,
    pub message_id: Option<u64>,
    pub started_at: Instant,
    pub game: ActiveGame,
}

#[derive(Default)]
pub struct GameStore {
    pub stats: HashMap<(u64, u64), PlayerStats>,
    pub sessions: HashMap<u64, GameSession>,
    pub next_session_id: u64,
}

pub fn load_store() -> GameStore {
    let mut store = GameStore {
        stats: HashMap::new(),
        sessions: HashMap::new(),
        next_session_id: 1,
    };

    let Ok(raw) = fs::read_to_string(GAMES_FILE) else {
        return store;
    };
    let Ok(Value::Object(guilds)) = serde_json::from_str::<Value>(&raw) else {
        return store;
    };

    for (gid_str, players_val) in guilds {
        let Ok(gid) = gid_str.parse::<u64>() else {
            continue;
        };
        let Some(players_obj) = players_val.as_object() else {
            continue;
        };
        for (uid_str, item) in players_obj.iter().take(MAX_PLAYERS_PER_GUILD) {
            let Ok(uid) = uid_str.parse::<u64>() else {
                continue;
            };
            let username = item
                .get("username")
                .and_then(Value::as_str)
                .unwrap_or("Player")
                .chars()
                .take(40)
                .collect();
            store.stats.insert(
                (gid, uid),
                PlayerStats {
                    user_id: uid,
                    username,
                    points: item.get("points").and_then(Value::as_u64).unwrap_or(0),
                    wins: item.get("wins").and_then(Value::as_u64).unwrap_or(0),
                    losses: item.get("losses").and_then(Value::as_u64).unwrap_or(0),
                    streak: item.get("streak").and_then(Value::as_u64).unwrap_or(0),
                    best_streak: item.get("best_streak").and_then(Value::as_u64).unwrap_or(0),
                    trivia_wins: item.get("trivia_wins").and_then(Value::as_u64).unwrap_or(0),
                    bomb_wins: item.get("bomb_wins").and_then(Value::as_u64).unwrap_or(0),
                    music_wins: item.get("music_wins").and_then(Value::as_u64).unwrap_or(0),
                    scramble_wins: item.get("scramble_wins").and_then(Value::as_u64).unwrap_or(0),
                },
            );
        }
    }

    store
}

impl GameStore {
    pub fn save(&self) {
        let mut by_guild: HashMap<u64, serde_json::Map<String, Value>> = HashMap::new();
        for (&(gid, uid), p) in &self.stats {
            by_guild.entry(gid).or_default().insert(
                uid.to_string(),
                json!({
                    "username": p.username,
                    "points": p.points,
                    "wins": p.wins,
                    "losses": p.losses,
                    "streak": p.streak,
                    "best_streak": p.best_streak,
                    "trivia_wins": p.trivia_wins,
                    "bomb_wins": p.bomb_wins,
                    "music_wins": p.music_wins,
                    "scramble_wins": p.scramble_wins
                }),
            );
        }
        let mut root = serde_json::Map::new();
        for (gid, map) in by_guild {
            root.insert(gid.to_string(), Value::Object(map));
        }
        atomic_write_file(GAMES_FILE, &Value::Object(root).to_string());
    }

    pub fn prune_expired_sessions(&mut self) {
        let now = Instant::now();
        let ttl = Duration::from_secs(SESSION_TTL_SECS);
        self.sessions
            .retain(|_, s| now.saturating_duration_since(s.started_at) <= ttl);
        if self.sessions.len() > MAX_ACTIVE_SESSIONS {
            if let Some(&oldest_ch) = self
                .sessions
                .iter()
                .min_by_key(|(_, s)| s.started_at)
                .map(|(ch, _)| ch)
            {
                self.sessions.remove(&oldest_ch);
            }
        }
    }

    pub fn start_session(
        &mut self,
        _guild_id: u64,
        channel_id: u64,
        message_id: Option<u64>,
        game: ActiveGame,
    ) -> u64 {
        self.prune_expired_sessions();
        let id = self.next_session_id.max(1);
        self.next_session_id = id.saturating_add(1);
        self.sessions.insert(
            channel_id,
            GameSession {
                id,
                message_id,
                started_at: Instant::now(),
                game,
            },
        );
        id
    }

    pub fn get_session(&self, channel_id: u64) -> Option<&GameSession> {
        let s = self.sessions.get(&channel_id)?;
        if Instant::now().saturating_duration_since(s.started_at)
            > Duration::from_secs(SESSION_TTL_SECS)
        {
            return None;
        }
        Some(s)
    }

    pub fn get_session_mut(&mut self, channel_id: u64) -> Option<&mut GameSession> {
        self.prune_expired_sessions();
        self.sessions.get_mut(&channel_id)
    }

    pub fn set_session_message_id(&mut self, channel_id: u64, session_id: u64, msg_id: u64) {
        if let Some(s) = self.sessions.get_mut(&channel_id) {
            if s.id == session_id {
                s.message_id = Some(msg_id);
            }
        }
    }

    pub fn remove_session(&mut self, channel_id: u64) -> Option<GameSession> {
        self.sessions.remove(&channel_id)
    }

    /// Awards points + streak bonus and persists leaderboard.
    /// Returns `(earned_points, new_total_points, new_streak)`.
    pub fn record_win(
        &mut self,
        guild_id: u64,
        user_id: u64,
        username: &str,
        kind: GameKind,
        base_points: u64,
    ) -> (u64, u64, u64) {
        let entry = self
            .stats
            .entry((guild_id, user_id))
            .or_insert_with(|| PlayerStats::new(user_id, username));
        entry.username = username.chars().take(40).collect();
        entry.wins = entry.wins.saturating_add(1);
        entry.streak = entry.streak.saturating_add(1);
        if entry.streak > entry.best_streak {
            entry.best_streak = entry.streak;
        }
        match kind {
            GameKind::Trivia => entry.trivia_wins = entry.trivia_wins.saturating_add(1),
            GameKind::Bomb => entry.bomb_wins = entry.bomb_wins.saturating_add(1),
            GameKind::MusicQuiz => entry.music_wins = entry.music_wins.saturating_add(1),
            GameKind::Scramble => entry.scramble_wins = entry.scramble_wins.saturating_add(1),
        }
        let streak_bonus = entry.streak.saturating_sub(1).saturating_mul(5).min(25);
        let earned = base_points.saturating_add(streak_bonus);
        entry.points = entry.points.saturating_add(earned);
        let total = entry.points;
        let streak = entry.streak;
        self.save();
        (earned, total, streak)
    }

    pub fn record_loss(&mut self, guild_id: u64, user_id: u64, username: &str) {
        let entry = self
            .stats
            .entry((guild_id, user_id))
            .or_insert_with(|| PlayerStats::new(user_id, username));
        entry.username = username.chars().take(40).collect();
        entry.losses = entry.losses.saturating_add(1);
        entry.streak = 0;
        self.save();
    }

    pub fn guild_leaderboard(&self, guild_id: u64, limit: usize) -> Vec<PlayerStats> {
        let mut list: Vec<PlayerStats> = self
            .stats
            .iter()
            .filter(|(&(gid, _), p)| gid == guild_id && (p.points > 0 || p.wins > 0))
            .map(|(_, p)| p.clone())
            .collect();
        list.sort_by(|a, b| {
            b.points
                .cmp(&a.points)
                .then_with(|| b.wins.cmp(&a.wins))
                .then_with(|| b.best_streak.cmp(&a.best_streak))
        });
        list.truncate(limit);
        list
    }

    pub fn player_rank_and_stats(&self, guild_id: u64, user_id: u64) -> Option<(usize, PlayerStats)> {
        let board = self.guild_leaderboard(guild_id, MAX_PLAYERS_PER_GUILD);
        for (idx, p) in board.into_iter().enumerate() {
            if p.user_id == user_id {
                return Some((idx + 1, p));
            }
        }
        self.stats
            .get(&(guild_id, user_id))
            .cloned()
            .map(|p| (0, p))
    }
}

#[cfg(test)]
mod tests {
    use super::{rand_range, GameKind, GameStore, PlayerStats};

    #[test]
    fn rand_range_stays_within_bounds() {
        for _ in 0..100 {
            let v = rand_range(2, 99);
            assert!((2..=99).contains(&v));
        }
    }

    #[test]
    fn leaderboard_sorts_by_points_then_wins() {
        let mut store = GameStore::default();
        store.stats.insert(
            (1, 10),
            PlayerStats {
                user_id: 10,
                username: "A".to_string(),
                points: 50,
                wins: 2,
                losses: 0,
                streak: 1,
                best_streak: 2,
                trivia_wins: 2,
                bomb_wins: 0,
                music_wins: 0,
                scramble_wins: 0,
            },
        );
        store.stats.insert(
            (1, 20),
            PlayerStats {
                user_id: 20,
                username: "B".to_string(),
                points: 120,
                wins: 4,
                losses: 1,
                streak: 3,
                best_streak: 3,
                trivia_wins: 1,
                bomb_wins: 2,
                music_wins: 1,
                scramble_wins: 0,
            },
        );
        let top = store.guild_leaderboard(1, 5);
        assert_eq!(top.len(), 2);
        assert_eq!(top[0].user_id, 20);
        assert_eq!(top[1].user_id, 10);
        assert_eq!(GameKind::Trivia, GameKind::Trivia);
    }
}
