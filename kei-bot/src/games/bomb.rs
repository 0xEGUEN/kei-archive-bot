use crate::games::rand_range;

pub const BOMB_WIN_POINTS: u64 = 30;
pub const BOMB_MIN_BOUND: u64 = 1;
pub const BOMB_MAX_BOUND: u64 = 100;

#[derive(Clone, Debug)]
pub struct BombRound {
    pub secret: u64,
    pub low: u64,
    pub high: u64,
    pub turns: usize,
    pub last_player: Option<(u64, String)>,
    pub prev_safe_player: Option<(u64, String)>,
    pub history: Vec<String>,
    pub exploded_by: Option<(u64, String)>,
    pub winner: Option<(u64, String, u64, u64)>, // (uid, name, earned, streak)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BombGuessOutcome {
    OutOfRange { min_valid: u64, max_valid: u64 },
    AlreadyFinished,
    Safe { new_low: u64, new_high: u64 },
    Exploded { secret: u64 },
}

impl BombRound {
    pub fn new() -> Self {
        Self {
            secret: rand_range(BOMB_MIN_BOUND + 1, BOMB_MAX_BOUND - 1),
            low: BOMB_MIN_BOUND,
            high: BOMB_MAX_BOUND,
            turns: 0,
            last_player: None,
            prev_safe_player: None,
            history: Vec::new(),
            exploded_by: None,
            winner: None,
        }
    }

    pub fn min_valid(&self) -> u64 {
        self.low.saturating_add(1)
    }

    pub fn max_valid(&self) -> u64 {
        self.high.saturating_sub(1)
    }

    pub fn remaining_numbers(&self) -> u64 {
        self.max_valid()
            .saturating_sub(self.min_valid())
            .saturating_add(1)
    }

    pub fn is_finished(&self) -> bool {
        self.exploded_by.is_some()
    }

    /// Generates up to 3 smart quick-pick buttons inside the current valid range.
    pub fn quick_picks(&self) -> Vec<u64> {
        if self.is_finished() || self.min_valid() > self.max_valid() {
            return Vec::new();
        }
        let lo = self.min_valid();
        let hi = self.max_valid();
        let span = hi - lo + 1;
        if span == 1 {
            return vec![lo];
        }
        if span == 2 {
            return vec![lo, hi];
        }
        if span == 3 {
            return vec![lo, lo + 1, hi];
        }
        let q1 = lo + span / 4;
        let mid = lo + span / 2;
        let q3 = lo + (span * 3) / 4;
        let mut out = Vec::with_capacity(3);
        for v in [q1, mid, q3] {
            if v >= lo && v <= hi && !out.contains(&v) {
                out.push(v);
            }
        }
        out
    }

    pub fn danger_bar(&self) -> String {
        let rem = self.remaining_numbers();
        let total_slots = 10usize;
        let pct_danger = 1.0 - (rem as f64 / 98.0).clamp(0.0, 1.0);
        let filled = ((pct_danger * total_slots as f64).round() as usize).min(total_slots);
        let empty = total_slots.saturating_sub(filled);
        let icon = if rem <= 5 {
            '🟥'
        } else if rem <= 20 {
            '🟧'
        } else {
            '🟨'
        };
        let mut bar = String::new();
        for _ in 0..filled {
            bar.push(icon);
        }
        for _ in 0..empty {
            bar.push('🟩');
        }
        bar
    }

    pub fn apply_guess(&mut self, user_id: u64, username: &str, guess: u64) -> BombGuessOutcome {
        if self.is_finished() {
            return BombGuessOutcome::AlreadyFinished;
        }
        let min_v = self.min_valid();
        let max_v = self.max_valid();
        if guess < min_v || guess > max_v {
            return BombGuessOutcome::OutOfRange {
                min_valid: min_v,
                max_valid: max_v,
            };
        }

        self.turns = self.turns.saturating_add(1);
        let short_name: String = username.chars().take(24).collect();

        if guess == self.secret {
            self.exploded_by = Some((user_id, short_name.clone()));
            self.history
                .push(format!("💥 **{short_name}** menebak **`{guess}`** — DUARRR!!"));
            if self.history.len() > 6 {
                self.history.remove(0);
            }
            return BombGuessOutcome::Exploded {
                secret: self.secret,
            };
        }

        if guess < self.secret {
            self.low = guess;
        } else {
            self.high = guess;
        }

        if let Some((prev_uid, prev_name)) = &self.last_player {
            if *prev_uid != user_id {
                self.prev_safe_player = Some((*prev_uid, prev_name.clone()));
            }
        }
        self.last_player = Some((user_id, short_name.clone()));
        self.history.push(format!(
            "✅ **{short_name}** menebak `{guess}` *(rentang `{}`–`{}`)*",
            self.min_valid(),
            self.max_valid()
        ));
        if self.history.len() > 6 {
            self.history.remove(0);
        }

        BombGuessOutcome::Safe {
            new_low: self.low,
            new_high: self.high,
        }
    }
}

impl Default for BombRound {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::{BombGuessOutcome, BombRound};

    #[test]
    fn narrows_range_and_explodes_on_secret() {
        let mut r = BombRound::new();
        r.secret = 42;
        assert_eq!(
            r.apply_guess(1, "Adwa", 20),
            BombGuessOutcome::Safe {
                new_low: 20,
                new_high: 100
            }
        );
        assert_eq!(
            r.apply_guess(2, "Budi", 60),
            BombGuessOutcome::Safe {
                new_low: 20,
                new_high: 60
            }
        );
        assert_eq!(
            r.apply_guess(1, "Adwa", 15),
            BombGuessOutcome::OutOfRange {
                min_valid: 21,
                max_valid: 59
            }
        );
        assert_eq!(
            r.apply_guess(1, "Adwa", 42),
            BombGuessOutcome::Exploded { secret: 42 }
        );
        assert!(r.is_finished());
    }
}
