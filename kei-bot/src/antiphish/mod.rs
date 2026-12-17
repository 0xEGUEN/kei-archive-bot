pub mod scanner;
pub mod vision;

use std::{
    collections::{HashMap, HashSet},
    fs,
    time::{Duration, Instant},
};

use image::{imageops::{self, FilterType}, DynamicImage};
use serde_json::{json, Value};

use crate::{
    config::atomic_write_file,
    moderation_tools::{format_duration_human, now_unix_secs},
};

pub const ANTIPHISH_FILE: &str = ".bin/antiphish.json";
pub const DEFAULT_TIMEOUT_SECS: u64 = 3600; // 1 jam
pub const DHASH_MAX_HAMMING: u32 = 8;
pub const DHASH_DEDUP_HAMMING: u32 = 4;
pub const TRACK_WINDOW_SECS: u64 = 60;
pub const QUARANTINE_SECS: u64 = 45;

const MAX_STORED_HASHES: usize = 250;
const MAX_RECENT_INCIDENTS: usize = 25;
const MAX_TRACKED_MSGS_PER_USER: usize = 32;
const MAX_TRACKED_USERS: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AntiPhishAction {
    Timeout,
    Kick,
    Ban,
    DeleteOnly,
}

impl AntiPhishAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Timeout => "timeout",
            Self::Kick => "kick",
            Self::Ban => "ban",
            Self::DeleteOnly => "delete_only",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "kick" => Self::Kick,
            "ban" => Self::Ban,
            "delete_only" | "delete" => Self::DeleteOnly,
            _ => Self::Timeout,
        }
    }

    pub fn label(self, timeout_secs: u64) -> String {
        match self {
            Self::Timeout => format!("Timeout ({})", format_duration_human(timeout_secs)),
            Self::Kick => "Kick Member".to_string(),
            Self::Ban => "Ban + Hapus 1 Hari".to_string(),
            Self::DeleteOnly => "Hapus Pesan Saja".to_string(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct PhishHashEntry {
    pub id: u64,
    pub hash: u64,
    pub label: String,
    pub added_by: String,
    pub added_at: u64,
}

#[derive(Clone, Debug)]
pub struct AntiPhishIncident {
    pub id: u64,
    pub guild_id: u64,
    pub user_id: u64,
    pub username: String,
    pub reason: String,
    pub action_taken: String,
    pub deleted_count: usize,
    pub channel_ids: Vec<u64>,
    pub learned_hash_ids: Vec<u64>,
    pub timestamp: u64,
}

#[derive(Clone, Debug)]
pub struct TrackedImageMsg {
    pub channel_id: u64,
    pub message_id: u64,
    pub image_count: usize,
    pub has_mass_mention: bool,
    pub at: Instant,
    pub image_urls: Vec<String>,
    pub file_sizes: Vec<u64>,
}

pub struct AntiPhishStore {
    pub enabled: bool,
    pub ai_vision_enabled: bool,
    pub strict_scan: bool,
    pub dm_notify: bool,
    pub action: AntiPhishAction,
    pub timeout_secs: u64,
    pub log_channel_id: Option<u64>,
    pub whitelist_channels: Vec<u64>,
    pub blocked_total: u64,
    pub next_hash_id: u64,
    pub next_incident_id: u64,
    pub hashes: Vec<PhishHashEntry>,
    pub incidents: Vec<AntiPhishIncident>,

    // Runtime-only tracking (cleared on restart)
    pub recent_user_images: HashMap<(u64, u64), Vec<TrackedImageMsg>>,
    pub quarantined_users: HashMap<(u64, u64), Instant>,
    pub vision_inflight: HashSet<(u64, u64)>,
    pub vision_cooldown: HashMap<(u64, u64), Instant>,
}

impl Default for AntiPhishStore {
    fn default() -> Self {
        Self {
            enabled: true,
            ai_vision_enabled: true,
            strict_scan: false,
            dm_notify: true,
            action: AntiPhishAction::Timeout,
            timeout_secs: DEFAULT_TIMEOUT_SECS,
            log_channel_id: None,
            whitelist_channels: Vec::new(),
            blocked_total: 0,
            next_hash_id: 1,
            next_incident_id: 1,
            hashes: Vec::new(),
            incidents: Vec::new(),
            recent_user_images: HashMap::new(),
            quarantined_users: HashMap::new(),
            vision_inflight: HashSet::new(),
            vision_cooldown: HashMap::new(),
        }
    }
}

/// Computes a 64-bit horizontal difference hash (dHash) resistant to resizing and re-compression.
/// Returns `None` for near-solid/blank images to prevent false hash collisions.
pub fn compute_dhash64(img: &DynamicImage) -> Option<u64> {
    let gray = img.grayscale().to_luma8();
    let small = imageops::resize(&gray, 9, 8, FilterType::Triangle);

    let mut hash: u64 = 0;
    for y in 0..8u32 {
        for x in 0..8u32 {
            let left = small.get_pixel(x, y)[0];
            let right = small.get_pixel(x + 1, y)[0];
            if left > right {
                hash |= 1u64 << (y * 8 + x);
            }
        }
    }

    let ones = hash.count_ones();
    if !(6..=58).contains(&ones) {
        return None;
    }
    Some(hash)
}

#[inline]
pub fn hamming_distance(a: u64, b: u64) -> u32 {
    (a ^ b).count_ones()
}

pub fn format_hash_hex(hash: u64) -> String {
    format!("{hash:016x}")
}

pub fn parse_hash_hex(raw: &str) -> Option<u64> {
    u64::from_str_radix(raw.trim().trim_start_matches("0x"), 16).ok()
}

pub fn load_store() -> AntiPhishStore {
    let Ok(raw) = fs::read_to_string(ANTIPHISH_FILE) else {
        return AntiPhishStore::default();
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return AntiPhishStore::default();
    };

    let mut store = AntiPhishStore::default();
    if let Some(b) = val.get("enabled").and_then(Value::as_bool) {
        store.enabled = b;
    }
    if let Some(b) = val.get("ai_vision_enabled").and_then(Value::as_bool) {
        store.ai_vision_enabled = b;
    }
    if let Some(b) = val.get("strict_scan").and_then(Value::as_bool) {
        store.strict_scan = b;
    }
    if let Some(b) = val.get("dm_notify").and_then(Value::as_bool) {
        store.dm_notify = b;
    }
    if let Some(a) = val.get("action").and_then(Value::as_str) {
        store.action = AntiPhishAction::parse(a);
    }
    if let Some(secs) = val.get("timeout_secs").and_then(Value::as_u64) {
        store.timeout_secs = secs.clamp(60, 28 * 86_400);
    }
    store.log_channel_id = val
        .get("log_channel_id")
        .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
        .filter(|&id| id > 0);

    if let Some(arr) = val.get("whitelist_channels").and_then(Value::as_array) {
        for item in arr {
            if let Some(cid) = item
                .as_u64()
                .or_else(|| item.as_str().and_then(|s| s.parse::<u64>().ok()))
            {
                if cid > 0 && !store.whitelist_channels.contains(&cid) {
                    store.whitelist_channels.push(cid);
                }
            }
        }
    }

    store.blocked_total = val
        .get("blocked_total")
        .and_then(Value::as_u64)
        .unwrap_or(0);

    if let Some(arr) = val.get("hashes").and_then(Value::as_array) {
        for item in arr.iter().take(MAX_STORED_HASHES) {
            let Some(id) = item.get("id").and_then(Value::as_u64) else {
                continue;
            };
            let Some(hash) = item
                .get("hash")
                .and_then(Value::as_str)
                .and_then(parse_hash_hex)
            else {
                continue;
            };
            let label = item
                .get("label")
                .and_then(Value::as_str)
                .unwrap_or("Phishing Image")
                .trim()
                .chars()
                .take(80)
                .collect();
            let added_by = item
                .get("added_by")
                .and_then(Value::as_str)
                .unwrap_or("Auto")
                .chars()
                .take(48)
                .collect();
            let added_at = item.get("added_at").and_then(Value::as_u64).unwrap_or(0);
            store.hashes.push(PhishHashEntry {
                id,
                hash,
                label,
                added_by,
                added_at,
            });
        }
    }

    if let Some(arr) = val.get("incidents").and_then(Value::as_array) {
        for item in arr.iter().take(MAX_RECENT_INCIDENTS) {
            let Some(id) = item.get("id").and_then(Value::as_u64) else {
                continue;
            };
            let guild_id = item
                .get("guild_id")
                .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
                .unwrap_or(0);
            let user_id = item
                .get("user_id")
                .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
                .unwrap_or(0);
            let username = item
                .get("username")
                .and_then(Value::as_str)
                .unwrap_or("User")
                .to_string();
            let reason = item
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("Phishing")
                .to_string();
            let action_taken = item
                .get("action_taken")
                .and_then(Value::as_str)
                .unwrap_or("Timeout")
                .to_string();
            let deleted_count = item
                .get("deleted_count")
                .and_then(Value::as_u64)
                .unwrap_or(0) as usize;
            let channel_ids = item
                .get("channel_ids")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|v| {
                            v.as_u64()
                                .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
                        })
                        .collect()
                })
                .unwrap_or_default();
            let learned_hash_ids = item
                .get("learned_hash_ids")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_u64).collect())
                .unwrap_or_default();
            let timestamp = item.get("timestamp").and_then(Value::as_u64).unwrap_or(0);
            store.incidents.push(AntiPhishIncident {
                id,
                guild_id,
                user_id,
                username,
                reason,
                action_taken,
                deleted_count,
                channel_ids,
                learned_hash_ids,
                timestamp,
            });
        }
    }

    store.next_hash_id = store
        .hashes
        .iter()
        .map(|h| h.id)
        .max()
        .unwrap_or(0)
        .saturating_add(1);
    store.next_incident_id = store
        .incidents
        .iter()
        .map(|i| i.id)
        .max()
        .unwrap_or(0)
        .saturating_add(1);

    store
}

impl AntiPhishStore {
    pub fn save(&self) {
        let hashes_json: Vec<Value> = self
            .hashes
            .iter()
            .map(|h| {
                json!({
                    "id": h.id,
                    "hash": format_hash_hex(h.hash),
                    "label": h.label,
                    "added_by": h.added_by,
                    "added_at": h.added_at
                })
            })
            .collect();

        let incidents_json: Vec<Value> = self
            .incidents
            .iter()
            .map(|i| {
                json!({
                    "id": i.id,
                    "guild_id": i.guild_id.to_string(),
                    "user_id": i.user_id.to_string(),
                    "username": i.username,
                    "reason": i.reason,
                    "action_taken": i.action_taken,
                    "deleted_count": i.deleted_count,
                    "channel_ids": i.channel_ids.iter().map(|c| c.to_string()).collect::<Vec<_>>(),
                    "learned_hash_ids": i.learned_hash_ids,
                    "timestamp": i.timestamp
                })
            })
            .collect();

        let whitelist_json: Vec<String> = self
            .whitelist_channels
            .iter()
            .map(|c| c.to_string())
            .collect();

        let data = json!({
            "enabled": self.enabled,
            "ai_vision_enabled": self.ai_vision_enabled,
            "strict_scan": self.strict_scan,
            "dm_notify": self.dm_notify,
            "action": self.action.as_str(),
            "timeout_secs": self.timeout_secs,
            "log_channel_id": self.log_channel_id.map(|c| c.to_string()),
            "whitelist_channels": whitelist_json,
            "blocked_total": self.blocked_total,
            "hashes": hashes_json,
            "incidents": incidents_json
        });

        atomic_write_file(ANTIPHISH_FILE, &data.to_string());
    }

    pub fn is_channel_whitelisted(&self, channel_id: u64) -> bool {
        self.whitelist_channels.contains(&channel_id)
    }

    pub fn toggle_whitelist_channel(&mut self, channel_id: u64) -> bool {
        if let Some(pos) = self.whitelist_channels.iter().position(|&c| c == channel_id) {
            self.whitelist_channels.remove(pos);
            self.save();
            false
        } else {
            self.whitelist_channels.push(channel_id);
            self.save();
            true
        }
    }

    pub fn match_hash(&self, candidate: u64) -> Option<(PhishHashEntry, u32)> {
        let mut best: Option<(&PhishHashEntry, u32)> = None;
        for entry in &self.hashes {
            let dist = hamming_distance(entry.hash, candidate);
            if dist <= DHASH_MAX_HAMMING && best.is_none_or(|(_, b)| dist < b) {
                best = Some((entry, dist));
            }
        }
        best.map(|(e, d)| (e.clone(), d))
    }

    /// Adds a perceptual hash if no near-identical hash already exists.
    /// Returns `(hash_id, was_newly_inserted)`.
    pub fn add_hash(&mut self, hash: u64, label: &str, added_by: &str) -> (u64, bool) {
        if let Some(existing) = self
            .hashes
            .iter()
            .find(|h| hamming_distance(h.hash, hash) <= DHASH_DEDUP_HAMMING)
        {
            return (existing.id, false);
        }
        let id = self.next_hash_id;
        self.next_hash_id = self.next_hash_id.saturating_add(1);
        let clean_label: String = label.trim().chars().take(80).collect();
        self.hashes.insert(
            0,
            PhishHashEntry {
                id,
                hash,
                label: if clean_label.is_empty() {
                    "Phishing Image".to_string()
                } else {
                    clean_label
                },
                added_by: added_by.chars().take(48).collect(),
                added_at: now_unix_secs(),
            },
        );
        if self.hashes.len() > MAX_STORED_HASHES {
            self.hashes.truncate(MAX_STORED_HASHES);
        }
        self.save();
        (id, true)
    }

    pub fn remove_hashes_by_ids(&mut self, ids: &[u64]) -> usize {
        if ids.is_empty() {
            return 0;
        }
        let before = self.hashes.len();
        self.hashes.retain(|h| !ids.contains(&h.id));
        let removed = before.saturating_sub(self.hashes.len());
        if removed > 0 {
            self.save();
        }
        removed
    }

    pub fn clear_all_hashes(&mut self) -> usize {
        let count = self.hashes.len();
        if count > 0 {
            self.hashes.clear();
            self.save();
        }
        count
    }

    pub fn record_user_image_msg(
        &mut self,
        guild_id: u64,
        user_id: u64,
        msg: TrackedImageMsg,
    ) -> Vec<TrackedImageMsg> {
        let now = Instant::now();
        let window = Duration::from_secs(TRACK_WINDOW_SECS);
        if self.recent_user_images.len() >= MAX_TRACKED_USERS {
            self.recent_user_images.retain(|_, list| {
                list.retain(|m| now.saturating_duration_since(m.at) <= window);
                !list.is_empty()
            });
        }

        let list = self.recent_user_images.entry((guild_id, user_id)).or_default();
        list.retain(|m| now.saturating_duration_since(m.at) <= window);
        list.push(msg);
        if list.len() > MAX_TRACKED_MSGS_PER_USER {
            let drain = list.len() - MAX_TRACKED_MSGS_PER_USER;
            list.drain(0..drain);
        }
        list.clone()
    }

    pub fn drain_user_recent_msgs(&mut self, guild_id: u64, user_id: u64) -> Vec<TrackedImageMsg> {
        let now = Instant::now();
        let window = Duration::from_secs(TRACK_WINDOW_SECS);
        let mut items = self
            .recent_user_images
            .remove(&(guild_id, user_id))
            .unwrap_or_default();
        items.retain(|m| now.saturating_duration_since(m.at) <= window);
        items
    }

    pub fn is_quarantined(&mut self, guild_id: u64, user_id: u64) -> bool {
        let now = Instant::now();
        let ttl = Duration::from_secs(QUARANTINE_SECS);
        if let Some(&started) = self.quarantined_users.get(&(guild_id, user_id)) {
            if now.saturating_duration_since(started) <= ttl {
                return true;
            }
            self.quarantined_users.remove(&(guild_id, user_id));
        }
        false
    }

    /// Marks user as quarantined. Returns `true` if newly quarantined (caller owns lockdown execution),
    /// or `false` if already quarantined by another concurrent task.
    pub fn try_quarantine(&mut self, guild_id: u64, user_id: u64) -> bool {
        let now = Instant::now();
        let ttl = Duration::from_secs(QUARANTINE_SECS);
        self.quarantined_users
            .retain(|_, ts| now.saturating_duration_since(*ts) <= ttl);
        if self.quarantined_users.contains_key(&(guild_id, user_id)) {
            return false;
        }
        self.quarantined_users.insert((guild_id, user_id), now);
        true
    }

    pub fn clear_quarantine(&mut self, guild_id: u64, user_id: u64) {
        self.quarantined_users.remove(&(guild_id, user_id));
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_incident(
        &mut self,
        guild_id: u64,
        user_id: u64,
        username: String,
        reason: String,
        action_taken: String,
        deleted_count: usize,
        channel_ids: Vec<u64>,
        learned_hash_ids: Vec<u64>,
    ) -> u64 {
        let id = self.next_incident_id;
        self.next_incident_id = self.next_incident_id.saturating_add(1);
        self.blocked_total = self.blocked_total.saturating_add(1);
        self.incidents.insert(
            0,
            AntiPhishIncident {
                id,
                guild_id,
                user_id,
                username,
                reason,
                action_taken,
                deleted_count,
                channel_ids,
                learned_hash_ids,
                timestamp: now_unix_secs(),
            },
        );
        if self.incidents.len() > MAX_RECENT_INCIDENTS {
            self.incidents.truncate(MAX_RECENT_INCIDENTS);
        }
        self.save();
        id
    }

    pub fn find_incident(&self, incident_id: u64) -> Option<AntiPhishIncident> {
        self.incidents.iter().find(|i| i.id == incident_id).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::{compute_dhash64, hamming_distance, AntiPhishStore};
    use image::{imageops::FilterType, DynamicImage, Rgba, RgbaImage};

    fn make_patterned_image(w: u32, h: u32, brighten: i16) -> DynamicImage {
        let mut img = RgbaImage::new(w, h);
        for y in 0..h {
            for x in 0..w {
                let fx = (x as f32 / w as f32) * 6.28;
                let fy = (y as f32 / h as f32) * 6.28;
                let base = ((fx.sin() * 0.5 + 0.5) * 140.0 + (fy.cos() * 0.5 + 0.5) * 90.0) as i16;
                let v = (base + brighten).clamp(0, 255) as u8;
                img.put_pixel(x, y, Rgba([v, v.saturating_sub(20), 255 - v / 2, 255]));
            }
        }
        DynamicImage::ImageRgba8(img)
    }

    #[test]
    fn dhash_is_resistant_to_resize_and_brightness_shift() {
        let orig = make_patterned_image(320, 240, 0);
        let resized = orig.resize_exact(160, 120, FilterType::Triangle);
        let tweaked = make_patterned_image(200, 150, 15);

        let h1 = compute_dhash64(&orig).expect("patterned image should produce dhash");
        let h2 = compute_dhash64(&resized).expect("resized image should produce dhash");
        let h3 = compute_dhash64(&tweaked).expect("brightened image should produce dhash");

        assert!(hamming_distance(h1, h2) <= 4);
        assert!(hamming_distance(h1, h3) <= 6);
    }

    #[test]
    fn dhash_rejects_solid_blank_images() {
        let solid = DynamicImage::ImageRgba8(RgbaImage::from_pixel(64, 64, Rgba([18, 18, 18, 255])));
        assert!(compute_dhash64(&solid).is_none());
    }

    #[test]
    fn store_matches_within_hamming_threshold() {
        let mut store = AntiPhishStore::default();
        let h = 0x55aa_33cc_0f0f_f0f0u64;
        // Insert directly without writing disk in unit test
        store.hashes.push(super::PhishHashEntry {
            id: 1,
            hash: h,
            label: "MrBeast Scam".to_string(),
            added_by: "Test".to_string(),
            added_at: 0,
        });
        // Flip 4 bits
        let variant = h ^ 0x0000_0001_0002_0005u64;
        let matched = store.match_hash(variant);
        assert!(matched.is_some());
        assert_eq!(matched.unwrap().1, 4);
    }
}
