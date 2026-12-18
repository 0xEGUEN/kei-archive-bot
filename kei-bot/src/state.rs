use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{
        atomic::{AtomicBool, AtomicU16, AtomicU64, AtomicU8, Ordering},
        RwLock,
    },
    time::{Instant, SystemTime, UNIX_EPOCH},
};

use tokio::sync::mpsc;

use crate::{
    config::{load_saved_state, write_saved_state, AiUsagePersist, Config, LavalinkNodeConfig, PresenceConfig},
    media_search::CachedMediaSearch,
    music::{
        lyrics::LyricsResult,
        playlists::{load_playlists, sanitize_playlist_name, write_playlists, SavedPlaylist, SavedTrack},
    },
};

const MAX_LOG_LINES: usize = 80;

#[derive(Clone, Debug)]
pub enum BotCommand {
    JoinOrReconnect,
    Leave(Option<u64>),
    SetTarget { guild_id: u64, channel_id: u64 },
    ToggleMute,
    SetMute(bool),
    ToggleDeaf,
    UpdatePresence(PresenceConfig),
    LavalinkReady,
}

#[derive(Clone, Debug)]
pub struct CachedMusicCard {
    pub cache_key: String,
    pub png_bytes: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct LavalinkSession {
    pub name: String,
    pub base_url: String,
    pub password: String,
    pub session_id: String,
}

#[derive(Clone, Debug)]
pub enum LavalinkEvent {
    TrackStart { encoded: Option<String> },
    TrackEnd { reason: String, encoded: Option<String> },
    TrackException { message: String },
    TrackStuck,
    VoiceLost,
    NodeDisconnected,
}

#[derive(Clone, Debug)]
pub struct AiMessage {
    pub role: String,
    pub content: String,
}

#[derive(Clone, Debug, Default)]
pub struct AiUsageStats {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
    pub request_count: u64,
    pub last_prompt_tokens: u64,
    pub last_completion_tokens: u64,
    pub last_total_tokens: u64,
    pub last_estimated: bool,
    pub last_model: Option<String>,
    pub token_limit: Option<u64>,
    pub provider_limit_tokens: Option<u64>,
    pub provider_remaining_tokens: Option<u64>,
    pub provider_reset_tokens: Option<String>,
    pub provider_limit_requests: Option<u64>,
    pub provider_remaining_requests: Option<u64>,
    pub provider_credits_label: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Track {
    pub title: String,
    pub author: String,
    pub thumbnail: Option<String>,
    pub webpage_url: String,
    pub encoded: Option<String>,
    pub lazy_query: Option<String>,
    pub duration_secs: Option<u64>,
    pub requested_by: String,
    pub requested_by_id: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SleepTimerAction {
    LeaveVoice,
    StopMusic,
}

#[derive(Clone, Debug)]
pub struct SleepTimer {
    pub expires_at: Instant,
    pub action: SleepTimerAction,
    pub set_by: String,
}

#[derive(Clone, Debug)]
pub enum MusicCommand {
    Enqueue(Track),
    RemoveAt(usize),
    JumpTo(usize),
    Back,
    Skip,
    Stop,
    TogglePause,
    VolumeDown,
    VolumeUp,
    SetVolume(u16),
    SetFilter(String),
    Seek(u64),
    SeekRelative(i64),
    Shuffle,
    CycleLoop,
    SetLoop(u8),
    ToggleAutoplay,
    SetAutoplay(bool),
}

#[derive(Debug)]
pub struct OpusFrame {
    pub data: Vec<u8>,
    pub samples: u32,
}

#[derive(Clone, Debug)]
pub struct VoiceChannelEntry {
    pub guild_id: u64,
    pub id: u64,
    pub name: String,
    pub kind: u8,
}

#[derive(Clone, Debug)]
pub struct TextChannelEntry {
    pub guild_id: u64,
    pub id: u64,
    pub name: String,
}

#[derive(Clone, Debug)]
pub enum VoiceStatus {
    Idle,
    Connecting,
    Connected {
        endpoint: String,
        dave_version: u16,
    },
    Paused,
    Disconnected {
        reason: String,
    },
}

pub struct AppState {
    pub config: Config,
    pub started_at: Instant,
    pub bot_username: RwLock<String>,
    pub bot_avatar_url: RwLock<Option<String>>,
    pub bot_id: RwLock<Option<u64>>,
    pub application_id: RwLock<Option<u64>>,
    pub app_owner_ids: RwLock<Vec<u64>>,
    pub target_guild_id: AtomicU64,
    pub target_channel_id: AtomicU64,
    pub self_mute: AtomicBool,
    pub self_deaf: AtomicBool,
    pub paused: AtomicBool,
    pub gateway_ping_ms: AtomicU64,
    pub voice_status: RwLock<VoiceStatus>,
    pub voice_channels: RwLock<HashMap<u64, Vec<VoiceChannelEntry>>>,
    pub text_channels: RwLock<HashMap<u64, Vec<TextChannelEntry>>>,
    pub guild_names: RwLock<HashMap<u64, String>>,
    pub guild_owners: RwLock<HashMap<u64, u64>>,
    pub guild_roles: RwLock<HashMap<u64, HashMap<u64, u64>>>,
    pub guild_role_positions: RwLock<HashMap<u64, HashMap<u64, i64>>>,
    pub user_voice_channels: RwLock<HashMap<(u64, u64), u64>>,
    pub now_playing: RwLock<Option<Track>>,
    pub music_queue: RwLock<VecDeque<Track>>,
    pub music_history: RwLock<VecDeque<Track>>,
    pub music_paused: AtomicBool,
    pub volume: AtomicU16,
    pub audio_filter: RwLock<String>,
    pub loop_mode: AtomicU8, // 0 = Off, 1 = Track, 2 = Queue
    pub autoplay: AtomicBool,
    pub public_controls: AtomicBool,
    pub auto_leave_empty: AtomicBool,
    pub dm_enabled: AtomicBool,
    pub lavalink_ping_ms: AtomicU64,
    pub track_position_ms: AtomicU64,
    pub track_position_at: RwLock<Option<Instant>>,
    pub sleep_timer: RwLock<Option<SleepTimer>>,
    pub next_cache_id: AtomicU64,
    pub search_cache: RwLock<HashMap<u64, Vec<Track>>>,
    pub lyrics_cache: RwLock<HashMap<u64, LyricsResult>>,
    pub media_search_cache: RwLock<HashMap<u64, CachedMediaSearch>>,
    pub playlists: RwLock<Vec<SavedPlaylist>>,
    pub music_panel_channel_id: AtomicU64,
    pub music_panel_message_id: AtomicU64,
    pub music_card_cache: RwLock<Option<CachedMusicCard>>,
    pub music_panel_card_track: RwLock<Option<(u64, String)>>,
    pub lavalink: RwLock<Option<LavalinkSession>>,
    pub lavalink_voice_connected: AtomicBool,
    pub lavalink_force_switch: AtomicBool,
    pub lavalink_preferred_node: RwLock<Option<String>>,
    pub custom_lavalink_nodes: RwLock<Vec<LavalinkNodeConfig>>,
    pub mod_warns: RwLock<HashMap<(u64, u64), Vec<crate::moderation_tools::WarnEntry>>>,
    pub antiphish: RwLock<crate::antiphish::AntiPhishStore>,
    pub games: RwLock<crate::games::GameStore>,
    pub ai_enabled: AtomicBool,
    pub ai_voice_enabled: AtomicBool,
    pub ai_model: RwLock<String>,
    pub ai_system_prompt: RwLock<String>,
    pub ai_channel_id: AtomicU64,
    pub ai_memory: RwLock<HashMap<u64, (Instant, VecDeque<AiMessage>)>>,
    pub ai_cooldowns: RwLock<HashMap<u64, Instant>>,
    pub ai_usage: RwLock<AiUsageStats>,
    pub ai_known_users: RwLock<HashMap<u64, Vec<(u64, String)>>>,
    pub guild_members: RwLock<HashMap<u64, HashMap<u64, Vec<String>>>>,
    pub scanned_ai_channels: RwLock<HashSet<u64>>,
    pub guild_member_search_blocked: RwLock<HashSet<u64>>,
    pub presence: RwLock<PresenceConfig>,
    pub logs: RwLock<VecDeque<String>>,
    pub cmd_tx: mpsc::UnboundedSender<BotCommand>,
    pub music_tx: mpsc::UnboundedSender<MusicCommand>,
    pub opus_rx: tokio::sync::Mutex<mpsc::Receiver<OpusFrame>>,
}

impl AppState {
    pub fn new(
        config: Config,
        cmd_tx: mpsc::UnboundedSender<BotCommand>,
        music_tx: mpsc::UnboundedSender<MusicCommand>,
        opus_rx: mpsc::Receiver<OpusFrame>,
    ) -> Self {
        let saved = load_saved_state();
        let guild_id = saved.guild_id.or(config.guild_id).unwrap_or(0);
        let channel_id = saved.channel_id.or(config.voice_channel_id).unwrap_or(0);
        let mute = saved.self_mute.unwrap_or(config.self_mute);
        let deaf = saved.self_deaf.unwrap_or(config.self_deaf);
        let paused = saved.paused.unwrap_or(false);
        let public_controls = saved.public_controls.unwrap_or(config.public_controls);
        let auto_leave_empty = saved.auto_leave_empty.unwrap_or(false);
        let dm_enabled = saved.dm_enabled.unwrap_or(config.dm_enabled);
        let default_volume = saved.default_volume.unwrap_or(100);
        let ai_enabled = saved.ai_enabled.unwrap_or(config.ai.enabled);
        let ai_voice_enabled = saved.ai_voice_enabled.unwrap_or(false);
        let ai_model = saved
            .ai_model
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| config.ai.model.clone());
        let ai_system_prompt = saved
            .ai_system_prompt
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| config.ai.system_prompt.clone());
        let ai_channel_id = saved.ai_channel_id.or(config.ai.channel_id).unwrap_or(0);
        let ai_usage = AiUsageStats {
            prompt_tokens: saved.ai_prompt_tokens,
            completion_tokens: saved.ai_completion_tokens,
            total_tokens: saved.ai_total_tokens,
            request_count: saved.ai_request_count,
            token_limit: saved.ai_token_limit.or(config.ai.token_limit),
            ..AiUsageStats::default()
        };
        let loaded_playlists = load_playlists();
        let presence = PresenceConfig {
            online_status: saved
                .online_status
                .unwrap_or_else(|| config.default_presence.online_status.clone()),
            activity_type: saved
                .activity_type
                .unwrap_or(config.default_presence.activity_type),
            activity_text: saved
                .activity_text
                .unwrap_or_else(|| config.default_presence.activity_text.clone()),
        };

        let initial_status = if paused {
            VoiceStatus::Paused
        } else if guild_id != 0 && channel_id != 0 {
            VoiceStatus::Connecting
        } else {
            VoiceStatus::Idle
        };

        Self {
            config,
            started_at: Instant::now(),
            bot_username: RwLock::new("Starting...".to_string()),
            bot_avatar_url: RwLock::new(None),
            bot_id: RwLock::new(None),
            application_id: RwLock::new(None),
            app_owner_ids: RwLock::new(Vec::new()),
            target_guild_id: AtomicU64::new(guild_id),
            target_channel_id: AtomicU64::new(channel_id),
            self_mute: AtomicBool::new(mute),
            self_deaf: AtomicBool::new(deaf),
            paused: AtomicBool::new(paused),
            gateway_ping_ms: AtomicU64::new(0),
            voice_status: RwLock::new(initial_status),
            voice_channels: RwLock::new(HashMap::new()),
            text_channels: RwLock::new(HashMap::new()),
            guild_names: RwLock::new(HashMap::new()),
            guild_owners: RwLock::new(HashMap::new()),
            guild_roles: RwLock::new(HashMap::new()),
            guild_role_positions: RwLock::new(HashMap::new()),
            user_voice_channels: RwLock::new(HashMap::new()),
            now_playing: RwLock::new(None),
            music_queue: RwLock::new(VecDeque::new()),
            music_history: RwLock::new(VecDeque::new()),
            music_paused: AtomicBool::new(false),
            volume: AtomicU16::new(default_volume),
            audio_filter: RwLock::new("off".to_string()),
            loop_mode: AtomicU8::new(0),
            autoplay: AtomicBool::new(false),
            public_controls: AtomicBool::new(public_controls),
            auto_leave_empty: AtomicBool::new(auto_leave_empty),
            dm_enabled: AtomicBool::new(dm_enabled),
            lavalink_ping_ms: AtomicU64::new(0),
            track_position_ms: AtomicU64::new(0),
            track_position_at: RwLock::new(None),
            sleep_timer: RwLock::new(None),
            next_cache_id: AtomicU64::new(1),
            search_cache: RwLock::new(HashMap::new()),
            lyrics_cache: RwLock::new(HashMap::new()),
            media_search_cache: RwLock::new(HashMap::new()),
            playlists: RwLock::new(loaded_playlists),
            music_panel_channel_id: AtomicU64::new(0),
            music_panel_message_id: AtomicU64::new(0),
            music_card_cache: RwLock::new(None),
            music_panel_card_track: RwLock::new(None),
            lavalink: RwLock::new(None),
            lavalink_voice_connected: AtomicBool::new(false),
            lavalink_force_switch: AtomicBool::new(false),
            lavalink_preferred_node: RwLock::new(None),
            custom_lavalink_nodes: RwLock::new(saved.custom_lavalink_nodes),
            mod_warns: RwLock::new(crate::moderation_tools::load_warns()),
            antiphish: RwLock::new(crate::antiphish::load_store()),
            games: RwLock::new(crate::games::load_store()),
            ai_enabled: AtomicBool::new(ai_enabled),
            ai_voice_enabled: AtomicBool::new(ai_voice_enabled),
            ai_model: RwLock::new(ai_model),
            ai_system_prompt: RwLock::new(ai_system_prompt),
            ai_channel_id: AtomicU64::new(ai_channel_id),
            ai_memory: RwLock::new(HashMap::new()),
            ai_cooldowns: RwLock::new(HashMap::new()),
            ai_usage: RwLock::new(ai_usage),
            ai_known_users: RwLock::new(HashMap::new()),
            guild_members: RwLock::new(HashMap::new()),
            scanned_ai_channels: RwLock::new(HashSet::new()),
            guild_member_search_blocked: RwLock::new(HashSet::new()),
            presence: RwLock::new(presence),
            logs: RwLock::new(VecDeque::with_capacity(MAX_LOG_LINES)),
            cmd_tx,
            music_tx,
            opus_rx: tokio::sync::Mutex::new(opus_rx),
        }
    }

    pub fn is_bot_owner(&self, user_id: Option<u64>) -> bool {
        let Some(uid) = user_id else {
            return false;
        };
        if self.config.owner_id == Some(uid) {
            return true;
        }
        self.app_owner_ids
            .read()
            .map(|owners| owners.contains(&uid))
            .unwrap_or(false)
    }

    pub fn has_known_bot_owners(&self) -> bool {
        self.config.owner_id.is_some()
            || self
                .app_owner_ids
                .read()
                .map(|owners| !owners.is_empty())
                .unwrap_or(false)
    }

    pub fn get_presence(&self) -> PresenceConfig {
        self.presence
            .read()
            .map(|p| p.clone())
            .unwrap_or_else(|_| self.config.default_presence.clone())
    }

    pub fn persist_state(&self) {
        let p = self.get_presence();
        let custom_nodes = self.custom_lavalink_nodes();
        let ai_model = self.ai_model();
        let ai_prompt = self.ai_system_prompt();
        let usage = self.ai_usage_snapshot();
        let ai_usage_persist = AiUsagePersist {
            token_limit: usage.token_limit,
            prompt_tokens: usage.prompt_tokens,
            completion_tokens: usage.completion_tokens,
            total_tokens: usage.total_tokens,
            request_count: usage.request_count,
        };
        write_saved_state(
            self.guild_id(),
            self.channel_id(),
            self.is_muted(),
            self.is_deafened(),
            self.is_paused(),
            self.is_public_controls(),
            self.auto_leave_empty(),
            self.is_dm_enabled(),
            self.volume_percent(),
            &p,
            &custom_nodes,
            self.is_ai_enabled(),
            self.is_ai_voice_enabled(),
            &ai_model,
            &ai_prompt,
            self.ai_channel_id(),
            &ai_usage_persist,
        );
    }

    pub fn is_ai_enabled(&self) -> bool {
        self.ai_enabled.load(Ordering::Relaxed)
    }

    pub fn set_ai_enabled(&self, enabled: bool) -> bool {
        self.ai_enabled.store(enabled, Ordering::Relaxed);
        self.persist_state();
        enabled
    }

    pub fn is_ai_voice_enabled(&self) -> bool {
        self.ai_voice_enabled.load(Ordering::Relaxed)
    }

    pub fn toggle_ai_voice_enabled(&self) -> bool {
        let next = !self.is_ai_voice_enabled();
        self.ai_voice_enabled.store(next, Ordering::Relaxed);
        self.persist_state();
        next
    }

    pub fn ai_model(&self) -> String {
        self.ai_model
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| self.config.ai.model.clone())
    }

    pub fn set_ai_model(&self, model: &str) -> String {
        let trimmed = model.trim();
        let next = if trimmed.is_empty() {
            self.config.ai.model.clone()
        } else {
            trimmed.chars().take(120).collect()
        };
        if let Ok(mut g) = self.ai_model.write() {
            *g = next.clone();
        }
        self.persist_state();
        next
    }

    pub fn ai_system_prompt(&self) -> String {
        self.ai_system_prompt
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| self.config.ai.system_prompt.clone())
    }

    pub fn set_ai_system_prompt(&self, prompt: &str) -> String {
        let trimmed = prompt.trim();
        let next = if trimmed.is_empty() {
            self.config.ai.system_prompt.clone()
        } else {
            trimmed.chars().take(1500).collect()
        };
        if let Ok(mut g) = self.ai_system_prompt.write() {
            *g = next.clone();
        }
        self.persist_state();
        next
    }

    pub fn ai_channel_id(&self) -> Option<u64> {
        let v = self.ai_channel_id.load(Ordering::Relaxed);
        if v == 0 { None } else { Some(v) }
    }

    pub fn set_ai_channel_id(&self, ch_id: Option<u64>) {
        self.ai_channel_id
            .store(ch_id.unwrap_or(0), Ordering::Relaxed);
        self.persist_state();
    }

    pub fn clear_ai_memory_channel(&self, channel_id: u64) -> usize {
        self.ai_memory
            .write()
            .ok()
            .and_then(|mut m| m.remove(&channel_id).map(|(_, q)| q.len()))
            .unwrap_or(0)
    }

    pub fn clear_all_ai_memory(&self) -> usize {
        self.ai_memory
            .write()
            .ok()
            .map(|mut m| {
                let count: usize = m.values().map(|(_, q)| q.len()).sum();
                m.clear();
                count
            })
            .unwrap_or(0)
    }

    pub fn ai_memory_counts(&self) -> (usize, usize) {
        self.ai_memory
            .read()
            .ok()
            .map(|m| {
                let msgs: usize = m.values().map(|(_, q)| q.len()).sum();
                (m.len(), msgs)
            })
            .unwrap_or((0, 0))
    }

    pub fn ai_channel_memory_count(&self, channel_id: u64) -> usize {
        self.ai_memory
            .read()
            .ok()
            .and_then(|m| m.get(&channel_id).map(|(_, q)| q.len()))
            .unwrap_or(0)
    }

    pub fn remember_ai_user(&self, channel_id: u64, user_id: u64, name: &str) {
        let trimmed = name.trim();
        if channel_id == 0 || user_id == 0 || trimmed.is_empty() {
            return;
        }
        let clean: String = trimmed.chars().take(48).collect();
        if let Ok(mut map) = self.ai_known_users.write() {
            if map.len() >= 40 && !map.contains_key(&channel_id) {
                if let Some(&first_key) = map.keys().next() {
                    map.remove(&first_key);
                }
            }
            let list = map.entry(channel_id).or_default();
            if let Some(pos) = list
                .iter()
                .position(|(uid, n)| *uid == user_id && n.eq_ignore_ascii_case(&clean))
            {
                list.remove(pos);
            }
            list.push((user_id, clean));
            while list.len() > 40 {
                list.remove(0);
            }
        }
    }

    pub fn known_ai_users(&self, channel_id: u64) -> Vec<(u64, String)> {
        self.ai_known_users
            .read()
            .ok()
            .and_then(|m| m.get(&channel_id).cloned())
            .unwrap_or_default()
    }

    pub fn remember_guild_member_names(&self, guild_id: u64, user_id: u64, names: &[Option<&str>]) {
        if guild_id == 0 || user_id == 0 {
            return;
        }
        let mut cleaned = Vec::new();
        for raw in names.iter().flatten() {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            let alias: String = trimmed.chars().take(48).collect();
            if !cleaned
                .iter()
                .any(|existing: &String| existing.eq_ignore_ascii_case(&alias))
            {
                cleaned.push(alias);
            }
        }
        if cleaned.is_empty() {
            return;
        }

        if let Ok(mut guilds) = self.guild_members.write() {
            if guilds.len() >= 64 && !guilds.contains_key(&guild_id) {
                if let Some(&first_gid) = guilds.keys().next() {
                    guilds.remove(&first_gid);
                }
            }
            let members = guilds.entry(guild_id).or_default();
            if members.len() >= 2000 && !members.contains_key(&user_id) {
                return;
            }
            let entry = members.entry(user_id).or_default();
            for alias in cleaned {
                if !entry.iter().any(|e| e.eq_ignore_ascii_case(&alias)) {
                    entry.push(alias);
                }
            }
            while entry.len() > 6 {
                entry.remove(0);
            }
        }
    }

    pub fn known_guild_members_flat(&self, guild_id: u64) -> Vec<(u64, String)> {
        let Ok(guilds) = self.guild_members.read() else {
            return Vec::new();
        };
        let Some(members) = guilds.get(&guild_id) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (&uid, aliases) in members {
            for alias in aliases {
                out.push((uid, alias.clone()));
            }
        }
        out
    }

    pub fn known_all_guild_members_flat(&self) -> Vec<(u64, String)> {
        let Ok(guilds) = self.guild_members.read() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for members in guilds.values() {
            for (&uid, aliases) in members {
                for alias in aliases {
                    out.push((uid, alias.clone()));
                }
            }
        }
        out
    }

    fn collect_member_matches<'a>(
        members_iter: impl Iterator<Item = (&'a u64, &'a Vec<String>)>,
        tokens: &[String],
        limit: usize,
    ) -> Vec<(u64, Vec<String>)> {
        if tokens.is_empty() {
            return members_iter
                .take(limit)
                .map(|(&uid, aliases)| (uid, aliases.clone()))
                .collect();
        }

        let mut scored: Vec<(u8, u64, Vec<String>)> = Vec::new();
        for (&uid, aliases) in members_iter {
            let mut best = 0u8;
            for alias in aliases {
                let low = alias.to_ascii_lowercase();
                for tok in tokens {
                    if low == *tok {
                        best = best.max(10);
                    } else if low.split_whitespace().any(|w| w == tok || w.starts_with(tok)) {
                        best = best.max(6);
                    } else if tok.chars().count() >= 3 && low.contains(tok) {
                        best = best.max(3);
                    }
                }
            }
            if best > 0 {
                if let Some(existing) = scored.iter_mut().find(|(_, eid, _)| *eid == uid) {
                    existing.0 = existing.0.max(best);
                    for a in aliases {
                        if !existing.2.iter().any(|x| x.eq_ignore_ascii_case(a)) {
                            existing.2.push(a.clone());
                        }
                    }
                } else {
                    scored.push((best, uid, aliases.clone()));
                }
            }
        }
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        scored
            .into_iter()
            .take(limit)
            .map(|(_, uid, aliases)| (uid, aliases))
            .collect()
    }

    pub fn find_matching_guild_members(
        &self,
        guild_id: u64,
        prompt: &str,
        limit: usize,
    ) -> Vec<(u64, Vec<String>)> {
        let tokens = extract_member_query_tokens(prompt);
        let Ok(guilds) = self.guild_members.read() else {
            return Vec::new();
        };
        let Some(members) = guilds.get(&guild_id) else {
            return Vec::new();
        };
        Self::collect_member_matches(members.iter(), &tokens, limit)
    }

    pub fn find_matching_guild_members_all(
        &self,
        prompt: &str,
        limit: usize,
    ) -> Vec<(u64, Vec<String>)> {
        let tokens = extract_member_query_tokens(prompt);
        let Ok(guilds) = self.guild_members.read() else {
            return Vec::new();
        };
        Self::collect_member_matches(guilds.values().flat_map(|m| m.iter()), &tokens, limit)
    }

    pub fn ai_usage_snapshot(&self) -> AiUsageStats {
        self.ai_usage
            .read()
            .map(|u| u.clone())
            .unwrap_or_default()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_ai_usage(
        &self,
        prompt_tokens: u64,
        completion_tokens: u64,
        total_tokens: u64,
        estimated: bool,
        model: &str,
        provider_limit_tokens: Option<u64>,
        provider_remaining_tokens: Option<u64>,
        provider_reset_tokens: Option<String>,
        provider_limit_requests: Option<u64>,
        provider_remaining_requests: Option<u64>,
    ) {
        if let Ok(mut u) = self.ai_usage.write() {
            u.prompt_tokens = u.prompt_tokens.saturating_add(prompt_tokens);
            u.completion_tokens = u.completion_tokens.saturating_add(completion_tokens);
            u.total_tokens = u.total_tokens.saturating_add(total_tokens);
            u.request_count = u.request_count.saturating_add(1);
            u.last_prompt_tokens = prompt_tokens;
            u.last_completion_tokens = completion_tokens;
            u.last_total_tokens = total_tokens;
            u.last_estimated = estimated;
            u.last_model = Some(model.to_string());
            if provider_limit_tokens.is_some() {
                u.provider_limit_tokens = provider_limit_tokens;
            }
            if provider_remaining_tokens.is_some() {
                u.provider_remaining_tokens = provider_remaining_tokens;
            }
            if provider_reset_tokens.is_some() {
                u.provider_reset_tokens = provider_reset_tokens;
            }
            if provider_limit_requests.is_some() {
                u.provider_limit_requests = provider_limit_requests;
            }
            if provider_remaining_requests.is_some() {
                u.provider_remaining_requests = provider_remaining_requests;
            }
        }
        self.persist_state();
    }

    pub fn update_ai_provider_quota(
        &self,
        limit_tokens: Option<u64>,
        remaining_tokens: Option<u64>,
        reset_tokens: Option<String>,
        credits_label: Option<String>,
    ) {
        if let Ok(mut u) = self.ai_usage.write() {
            if limit_tokens.is_some() {
                u.provider_limit_tokens = limit_tokens;
            }
            if remaining_tokens.is_some() {
                u.provider_remaining_tokens = remaining_tokens;
            }
            if reset_tokens.is_some() {
                u.provider_reset_tokens = reset_tokens;
            }
            if credits_label.is_some() {
                u.provider_credits_label = credits_label;
            }
        }
    }

    pub fn set_ai_token_limit(&self, limit: Option<u64>) {
        if let Ok(mut u) = self.ai_usage.write() {
            u.token_limit = limit.filter(|&v| v > 0);
        }
        self.persist_state();
    }

    pub fn reset_ai_usage_counters(&self) -> u64 {
        let prev = if let Ok(mut u) = self.ai_usage.write() {
            let p = u.total_tokens;
            u.prompt_tokens = 0;
            u.completion_tokens = 0;
            u.total_tokens = 0;
            u.request_count = 0;
            u.last_prompt_tokens = 0;
            u.last_completion_tokens = 0;
            u.last_total_tokens = 0;
            u.last_estimated = false;
            p
        } else {
            0
        };
        self.persist_state();
        prev
    }

    pub fn log(&self, line: impl Into<String>) {
        let msg = line.into();
        println!("{msg}");
        self.push_log_entry(msg);
    }

    pub fn log_err(&self, line: impl Into<String>) {
        let msg = line.into();
        eprintln!("{msg}");
        self.push_log_entry(msg);
    }

    fn push_log_entry(&self, msg: String) {
        let ts = format_utc_hms();
        let entry = format!("[{ts}] {msg}");
        if let Ok(mut logs) = self.logs.write() {
            if logs.len() >= MAX_LOG_LINES {
                logs.pop_front();
            }
            logs.push_back(entry);
        }
    }

    pub fn set_status(&self, status: VoiceStatus) {
        if let Ok(mut s) = self.voice_status.write() {
            *s = status;
        }
    }

    pub fn get_status(&self) -> VoiceStatus {
        self.voice_status
            .read()
            .map(|s| s.clone())
            .unwrap_or(VoiceStatus::Idle)
    }

    pub fn guild_id(&self) -> Option<u64> {
        let v = self.target_guild_id.load(Ordering::Relaxed);
        if v == 0 { None } else { Some(v) }
    }

    pub fn channel_id(&self) -> Option<u64> {
        let v = self.target_channel_id.load(Ordering::Relaxed);
        if v == 0 { None } else { Some(v) }
    }

    pub fn target(&self) -> Option<(u64, u64)> {
        Some((self.guild_id()?, self.channel_id()?))
    }

    pub fn is_muted(&self) -> bool {
        self.self_mute.load(Ordering::Relaxed)
    }

    pub fn is_deafened(&self) -> bool {
        self.self_deaf.load(Ordering::Relaxed)
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    pub fn is_music_paused(&self) -> bool {
        self.music_paused.load(Ordering::Relaxed)
    }

    pub fn loop_mode(&self) -> u8 {
        self.loop_mode.load(Ordering::Relaxed)
    }

    pub fn loop_mode_label(&self) -> &'static str {
        match self.loop_mode() {
            1 => "Track",
            2 => "Queue",
            _ => "Off",
        }
    }

    pub fn is_autoplay(&self) -> bool {
        self.autoplay.load(Ordering::Relaxed)
    }

    pub fn set_music_panel_target(&self, channel_id: u64, message_id: u64) {
        self.music_panel_channel_id
            .store(channel_id, Ordering::Relaxed);
        self.music_panel_message_id
            .store(message_id, Ordering::Relaxed);
        if channel_id == 0 || message_id == 0 {
            if let Ok(mut g) = self.music_panel_card_track.write() {
                *g = None;
            }
        }
    }

    pub fn set_music_panel_card_uploaded(&self, message_id: u64, track_key: Option<String>) {
        if let Ok(mut g) = self.music_panel_card_track.write() {
            *g = track_key.map(|k| (message_id, k));
        }
    }

    pub fn music_panel_has_card_for(&self, message_id: u64, track_key: &str) -> bool {
        self.music_panel_card_track
            .read()
            .ok()
            .and_then(|g| g.as_ref().map(|(mid, k)| *mid == message_id && k == track_key))
            .unwrap_or(false)
    }

    pub fn music_panel_target(&self) -> Option<(u64, u64)> {
        let ch = self.music_panel_channel_id.load(Ordering::Relaxed);
        let msg = self.music_panel_message_id.load(Ordering::Relaxed);
        if ch != 0 && msg != 0 {
            Some((ch, msg))
        } else {
            None
        }
    }

    pub fn has_history(&self) -> bool {
        self.music_history
            .read()
            .map(|h| !h.is_empty())
            .unwrap_or(false)
    }

    pub fn uptime_secs(&self) -> u64 {
        self.started_at.elapsed().as_secs()
    }

    pub fn set_ping_ms(&self, ms: u64) {
        self.gateway_ping_ms.store(ms.max(1), Ordering::Relaxed);
    }

    pub fn ping_ms(&self) -> Option<u64> {
        let v = self.gateway_ping_ms.load(Ordering::Relaxed);
        if v == 0 { None } else { Some(v) }
    }

    pub fn channel_name(&self, guild_id: u64, channel_id: u64) -> Option<String> {
        self.voice_channels
            .read()
            .ok()?
            .get(&guild_id)?
            .iter()
            .find(|c| c.id == channel_id)
            .map(|c| c.name.clone())
    }

    pub fn all_voice_channels(&self) -> Vec<(String, VoiceChannelEntry)> {
        let names = self.guild_names.read().ok();
        let Ok(map) = self.voice_channels.read() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (gid, list) in map.iter() {
            let gname = names
                .as_ref()
                .and_then(|m| m.get(gid).cloned())
                .unwrap_or_else(|| gid.to_string());
            for ch in list {
                out.push((gname.clone(), ch.clone()));
            }
        }
        out
    }

    pub fn find_voice_channel_guild(&self, channel_id: u64) -> Option<u64> {
        let map = self.voice_channels.read().ok()?;
        for (gid, list) in map.iter() {
            if list.iter().any(|c| c.id == channel_id) {
                return Some(*gid);
            }
        }
        None
    }

    pub fn all_text_channels(&self) -> Vec<(String, TextChannelEntry)> {
        let names = self.guild_names.read().ok();
        let Ok(map) = self.text_channels.read() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (gid, list) in map.iter() {
            let gname = names
                .as_ref()
                .and_then(|m| m.get(gid).cloned())
                .unwrap_or_else(|| gid.to_string());
            for ch in list {
                out.push((gname.clone(), ch.clone()));
            }
        }
        out
    }

    pub fn find_text_channel_guild(&self, channel_id: u64) -> Option<u64> {
        let map = self.text_channels.read().ok()?;
        for (gid, list) in map.iter() {
            if list.iter().any(|c| c.id == channel_id) {
                return Some(*gid);
            }
        }
        None
    }

    pub fn user_voice_channel(&self, guild_id: u64, user_id: u64) -> Option<u64> {
        self.user_voice_channels
            .read()
            .ok()?
            .get(&(guild_id, user_id))
            .copied()
    }

    pub fn current_track(&self) -> Option<Track> {
        self.now_playing.read().ok()?.clone()
    }

    pub fn queue_snapshot(&self) -> Vec<Track> {
        self.music_queue
            .read()
            .map(|q| q.iter().cloned().collect())
            .unwrap_or_default()
    }

    pub fn send_cmd(&self, cmd: BotCommand) {
        let _ = self.cmd_tx.send(cmd);
    }

    pub fn send_music(&self, cmd: MusicCommand) {
        let _ = self.music_tx.send(cmd);
    }

    pub fn active_lavalink(&self) -> Option<LavalinkSession> {
        self.lavalink.read().ok()?.clone()
    }

    pub fn set_lavalink(&self, session: Option<LavalinkSession>) {
        if session.is_none() {
            self.lavalink_voice_connected.store(false, Ordering::Relaxed);
        }
        if let Ok(mut guard) = self.lavalink.write() {
            *guard = session;
        }
    }

    pub fn is_lavalink_voice_connected(&self) -> bool {
        self.lavalink_voice_connected.load(Ordering::Relaxed)
    }

    pub fn set_lavalink_voice_connected(&self, connected: bool) {
        self.lavalink_voice_connected
            .store(connected, Ordering::Relaxed);
    }

    pub fn request_lavalink_node(&self, node_name: Option<String>) {
        if let Ok(mut guard) = self.lavalink_preferred_node.write() {
            *guard = node_name;
        }
        self.lavalink_force_switch.store(true, Ordering::Relaxed);
    }

    pub fn take_preferred_lavalink_node(&self) -> Option<String> {
        self.lavalink_preferred_node.write().ok()?.take()
    }

    pub fn custom_lavalink_nodes(&self) -> Vec<LavalinkNodeConfig> {
        self.custom_lavalink_nodes
            .read()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn add_custom_lavalink_node(&self, node: LavalinkNodeConfig) {
        if let Ok(mut guard) = self.custom_lavalink_nodes.write() {
            guard.retain(|n| {
                !(n.host.eq_ignore_ascii_case(&node.host) && n.port == node.port)
            });
            guard.insert(0, node);
            if guard.len() > 10 {
                guard.truncate(10);
            }
        }
        self.persist_state();
    }

    pub fn clear_custom_lavalink_nodes(&self) -> usize {
        let removed = if let Ok(mut guard) = self.custom_lavalink_nodes.write() {
            let count = guard.len();
            guard.clear();
            count
        } else {
            0
        };
        if removed > 0 {
            self.persist_state();
        }
        removed
    }

    pub fn volume_percent(&self) -> u16 {
        self.volume.load(Ordering::Relaxed)
    }

    pub fn adjust_volume(&self, delta: i16) -> u16 {
        let cur = self.volume.load(Ordering::Relaxed) as i16;
        let next = (cur + delta).clamp(10, 150) as u16;
        self.volume.store(next, Ordering::Relaxed);
        next
    }

    pub fn push_history(&self, track: Track) {
        if let Ok(mut h) = self.music_history.write() {
            if h.len() >= 25 {
                h.pop_front();
            }
            h.push_back(track);
        }
    }

    pub fn pop_history(&self) -> Option<Track> {
        self.music_history.write().ok()?.pop_back()
    }

    pub fn cycle_loop_mode(&self) -> u8 {
        let next = (self.loop_mode.load(Ordering::Relaxed) + 1) % 3;
        self.loop_mode.store(next, Ordering::Relaxed);
        next
    }

    pub fn set_loop_mode(&self, mode: u8) -> u8 {
        let clamped = mode.min(2);
        self.loop_mode.store(clamped, Ordering::Relaxed);
        clamped
    }

    pub fn toggle_autoplay(&self) -> bool {
        let next = !self.autoplay.load(Ordering::Relaxed);
        self.autoplay.store(next, Ordering::Relaxed);
        next
    }

    pub fn set_autoplay(&self, enabled: bool) -> bool {
        self.autoplay.store(enabled, Ordering::Relaxed);
        enabled
    }

    pub fn is_public_controls(&self) -> bool {
        self.public_controls.load(Ordering::Relaxed)
    }

    pub fn toggle_public_controls(&self) -> bool {
        let next = !self.public_controls.load(Ordering::Relaxed);
        self.public_controls.store(next, Ordering::Relaxed);
        self.persist_state();
        next
    }

    pub fn auto_leave_empty(&self) -> bool {
        self.auto_leave_empty.load(Ordering::Relaxed)
    }

    pub fn toggle_auto_leave_empty(&self) -> bool {
        let next = !self.auto_leave_empty.load(Ordering::Relaxed);
        self.auto_leave_empty.store(next, Ordering::Relaxed);
        self.persist_state();
        next
    }

    pub fn is_dm_enabled(&self) -> bool {
        self.dm_enabled.load(Ordering::Relaxed)
    }

    pub fn toggle_dm_enabled(&self) -> bool {
        let next = !self.dm_enabled.load(Ordering::Relaxed);
        self.dm_enabled.store(next, Ordering::Relaxed);
        self.persist_state();
        next
    }

    pub fn cycle_default_volume(&self) -> u16 {
        let cur = self.volume_percent();
        let next = match cur {
            0..=59 => 75,
            60..=89 => 100,
            _ => 50,
        };
        self.volume.store(next, Ordering::Relaxed);
        self.persist_state();
        next
    }

    pub fn set_volume_percent(&self, vol: u16) -> u16 {
        let clamped = vol.clamp(10, 150);
        self.volume.store(clamped, Ordering::Relaxed);
        clamped
    }

    pub fn audio_filter(&self) -> String {
        self.audio_filter
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| "off".to_string())
    }

    pub fn set_audio_filter(&self, preset: &str) -> String {
        let normalized = match preset.trim().to_ascii_lowercase().as_str() {
            "bassboost" | "bass" => "bassboost",
            "nightcore" | "nc" => "nightcore",
            "slowed" | "slow" => "slowed",
            "vaporwave" | "vw" => "vaporwave",
            "8d" | "rotation" => "8d",
            "karaoke" => "karaoke",
            "tremolo" => "tremolo",
            _ => "off",
        }
        .to_string();
        if let Ok(mut guard) = self.audio_filter.write() {
            *guard = normalized.clone();
        }
        normalized
    }

    pub fn set_lavalink_ping(&self, ms: u64) {
        self.lavalink_ping_ms.store(ms, Ordering::Relaxed);
    }

    pub fn lavalink_ping_ms(&self) -> Option<u64> {
        let v = self.lavalink_ping_ms.load(Ordering::Relaxed);
        if v == 0 { None } else { Some(v) }
    }

    pub fn set_track_position(&self, pos_ms: u64) {
        self.track_position_ms.store(pos_ms, Ordering::Relaxed);
        if let Ok(mut guard) = self.track_position_at.write() {
            *guard = Some(Instant::now());
        }
    }

    pub fn reset_track_position(&self) {
        self.track_position_ms.store(0, Ordering::Relaxed);
        if let Ok(mut guard) = self.track_position_at.write() {
            *guard = None;
        }
    }

    pub fn current_position_ms(&self) -> u64 {
        let base = self.track_position_ms.load(Ordering::Relaxed);
        if self.current_track().is_none() || self.is_music_paused() {
            return base;
        }
        let elapsed = self
            .track_position_at
            .read()
            .ok()
            .and_then(|g| g.map(|t| t.elapsed().as_millis() as u64))
            .unwrap_or(0);
        let raw = base.saturating_add(elapsed);
        if let Some(dur) = self.current_track().and_then(|t| t.duration_secs) {
            raw.min(dur.saturating_mul(1000))
        } else {
            raw
        }
    }

    pub fn set_sleep_timer(&self, minutes: u64, action: SleepTimerAction, set_by: String) -> SleepTimer {
        let timer = SleepTimer {
            expires_at: Instant::now() + std::time::Duration::from_secs(minutes.saturating_mul(60)),
            action,
            set_by,
        };
        if let Ok(mut guard) = self.sleep_timer.write() {
            *guard = Some(timer.clone());
        }
        timer
    }

    pub fn clear_sleep_timer(&self) -> bool {
        if let Ok(mut guard) = self.sleep_timer.write() {
            return guard.take().is_some();
        }
        false
    }

    pub fn get_sleep_timer(&self) -> Option<SleepTimer> {
        self.sleep_timer.read().ok().and_then(|g| g.clone())
    }

    pub fn cache_search(&self, tracks: Vec<Track>) -> u64 {
        let id = self.next_cache_id.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut map) = self.search_cache.write() {
            if map.len() >= 12 {
                if let Some(&oldest) = map.keys().min() {
                    map.remove(&oldest);
                }
            }
            map.insert(id, tracks);
        }
        id
    }

    pub fn get_search_track(&self, search_id: u64, idx: usize) -> Option<Track> {
        self.search_cache
            .read()
            .ok()?
            .get(&search_id)?
            .get(idx)
            .cloned()
    }

    pub fn cache_lyrics(&self, res: LyricsResult) -> u64 {
        let id = self.next_cache_id.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut map) = self.lyrics_cache.write() {
            if map.len() >= 8 {
                if let Some(&oldest) = map.keys().min() {
                    map.remove(&oldest);
                }
            }
            map.insert(id, res);
        }
        id
    }

    pub fn get_lyrics(&self, lyrics_id: u64) -> Option<LyricsResult> {
        self.lyrics_cache.read().ok()?.get(&lyrics_id).cloned()
    }

    pub fn cache_media_search(&self, res: CachedMediaSearch) -> u64 {
        let id = self.next_cache_id.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut map) = self.media_search_cache.write() {
            if map.len() >= 16 {
                if let Some(&oldest) = map.keys().min() {
                    map.remove(&oldest);
                }
            }
            map.insert(id, res);
        }
        id
    }

    pub fn get_media_search(&self, cache_id: u64) -> Option<CachedMediaSearch> {
        self.media_search_cache.read().ok()?.get(&cache_id).cloned()
    }

    pub fn list_playlists(&self) -> Vec<SavedPlaylist> {
        self.playlists
            .read()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn save_current_playlist(&self, raw_name: &str, saved_by: String) -> Result<(String, usize), String> {
        let name = sanitize_playlist_name(raw_name);
        if name.is_empty() {
            return Err("Nama playlist tidak boleh kosong.".to_string());
        }

        let mut tracks = Vec::new();
        if let Some(cur) = self.current_track() {
            tracks.push(SavedTrack::from_track(&cur));
        }
        for t in self.queue_snapshot() {
            if tracks.len() >= 50 {
                break;
            }
            tracks.push(SavedTrack::from_track(&t));
        }
        if tracks.is_empty() {
            return Err("Tidak ada lagu yang sedang diputar atau di antrean untuk disimpan.".to_string());
        }

        let count = tracks.len();
        if let Ok(mut guard) = self.playlists.write() {
            guard.retain(|p| !p.name.eq_ignore_ascii_case(&name));
            guard.insert(
                0,
                SavedPlaylist {
                    name: name.clone(),
                    saved_by,
                    tracks,
                },
            );
            if guard.len() > 25 {
                guard.truncate(25);
            }
            write_playlists(&guard);
        }
        Ok((name, count))
    }

    pub fn get_playlist_by_name(&self, name: &str) -> Option<SavedPlaylist> {
        let target = name.trim();
        self.playlists
            .read()
            .ok()?
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(target))
            .cloned()
    }

    pub fn delete_playlist(&self, name: &str) -> bool {
        let target = name.trim();
        if let Ok(mut guard) = self.playlists.write() {
            let before = guard.len();
            guard.retain(|p| !p.name.eq_ignore_ascii_case(target));
            if guard.len() != before {
                write_playlists(&guard);
                return true;
            }
        }
        false
    }

    pub fn human_count_in_channel(&self, guild_id: u64, channel_id: u64) -> usize {
        let bot_id = self.bot_id.read().ok().and_then(|g| *g);
        self.user_voice_channels
            .read()
            .map(|m| {
                m.iter()
                    .filter(|(&(gid, uid), &cid)| {
                        gid == guild_id && cid == channel_id && Some(uid) != bot_id
                    })
                    .count()
            })
            .unwrap_or(0)
    }
}

pub fn format_mm_ss(secs: u64) -> String {
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

/// Parses timestamps like `90`, `1:30`, `1:02:05`, `1m30s`, `+15`, `-15`.
/// Returns `Ok((is_relative, signed_seconds))`.
pub fn parse_seek_input(raw: &str) -> Result<(bool, i64), String> {
    const MAX_SEEK_SECS: u64 = 86_400 * 30;
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return Err("Masukkan waktu tujuan, contoh: `1:30`, `90`, `+15`, atau `-15`.".to_string());
    }

    if let Some(rest) = trimmed.strip_prefix('+') {
        let secs = parse_absolute_secs(rest)?.min(MAX_SEEK_SECS);
        return Ok((true, secs as i64));
    }
    if let Some(rest) = trimmed.strip_prefix('-') {
        let secs = parse_absolute_secs(rest)?.min(MAX_SEEK_SECS);
        return Ok((true, -(secs as i64)));
    }

    let secs = parse_absolute_secs(&trimmed)?.min(MAX_SEEK_SECS);
    Ok((false, secs as i64))
}

fn parse_absolute_secs(s: &str) -> Result<u64, String> {
    let s = s.trim();
    if s.contains(':') {
        let parts: Vec<&str> = s.split(':').collect();
        if parts.len() == 2 {
            let m: u64 = parts[0]
                .parse()
                .map_err(|_| format!("Format waktu `{s}` tidak valid (contoh: `1:30`)."))?;
            let sec: u64 = parts[1]
                .parse()
                .map_err(|_| format!("Format waktu `{s}` tidak valid (contoh: `1:30`)."))?;
            return Ok(m.saturating_mul(60).saturating_add(sec));
        } else if parts.len() == 3 {
            let h: u64 = parts[0]
                .parse()
                .map_err(|_| format!("Format waktu `{s}` tidak valid."))?;
            let m: u64 = parts[1]
                .parse()
                .map_err(|_| format!("Format waktu `{s}` tidak valid."))?;
            let sec: u64 = parts[2]
                .parse()
                .map_err(|_| format!("Format waktu `{s}` tidak valid."))?;
            return Ok(h
                .saturating_mul(3600)
                .saturating_add(m.saturating_mul(60))
                .saturating_add(sec));
        }
        return Err(format!("Format waktu `{s}` tidak valid (contoh: `1:30`)."));
    }

    if let Ok(sec) = s.parse::<u64>() {
        return Ok(sec);
    }

    // Parse compact forms like `1m30s`, `2m`, `45s`, `1h5m`
    let mut total: u64 = 0;
    let mut num_buf = String::new();
    let mut matched_any = false;
    for ch in s.chars() {
        if ch.is_ascii_digit() {
            num_buf.push(ch);
        } else if matches!(ch, 'h' | 'm' | 's') && !num_buf.is_empty() {
            let n: u64 = num_buf
                .parse()
                .map_err(|_| format!("Format waktu `{s}` tidak valid."))?;
            num_buf.clear();
            matched_any = true;
            match ch {
                'h' => total = total.saturating_add(n.saturating_mul(3600)),
                'm' => total = total.saturating_add(n.saturating_mul(60)),
                's' => total = total.saturating_add(n),
                _ => {}
            }
        } else {
            return Err(format!(
                "Format waktu `{s}` tidak valid. Contoh: `1:30`, `90`, `2m15s`, `+15`, atau `-15`."
            ));
        }
    }
    if !num_buf.is_empty() {
        if let Ok(n) = num_buf.parse::<u64>() {
            total = total.saturating_add(n);
            matched_any = true;
        }
    }
    if matched_any {
        Ok(total)
    } else {
        Err(format!(
            "Format waktu `{s}` tidak valid. Contoh: `1:30`, `90`, `+15`, atau `-15`."
        ))
    }
}

pub fn format_duration(secs: u64) -> String {
    let days = secs / 86400;
    let hours = (secs % 86400) / 3600;
    let mins = (secs % 3600) / 60;
    let rem = secs % 60;
    if days > 0 {
        format!("{days}d {hours}h {mins}m {rem}s")
    } else if hours > 0 {
        format!("{hours}h {mins}m {rem}s")
    } else if mins > 0 {
        format!("{mins}m {rem}s")
    } else {
        format!("{rem}s")
    }
}

pub fn format_track_duration(secs: Option<u64>) -> String {
    match secs {
        Some(0) | None => "LIVE".to_string(),
        Some(s) => {
            let h = s / 3600;
            let m = (s % 3600) / 60;
            let r = s % 60;
            if h > 0 {
                format!("{h}h {m}m {r}s")
            } else if m > 0 {
                format!("{m}m {r}s")
            } else {
                format!("{r}s")
            }
        }
    }
}

fn format_utc_hms() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let h = (secs % 86400) / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    format!("{h:02}:{m:02}:{s:02}Z")
}

pub fn extract_member_query_tokens(prompt: &str) -> Vec<String> {
    const STOPWORDS: &[&str] = &[
        "yang", "dan", "atau", "ini", "itu", "ada", "tidak", "nggak", "enggak", "gak", "bukan",
        "tolong", "coba", "panggil", "panggilin", "tag", "tagin", "mention", "ping", "suruh",
        "bilang", "bilangin", "kasih", "kirim", "buat", "untuk", "dari", "sama", "dengan",
        "bisa", "mau", "dong", "aja", "saja", "deh", "sih", "lah", "kok", "tuh", "yah",
        "trus", "terus", "lalu", "habis", "udah", "sudah", "belum", "lagi", "kalau", "kalo",
        "aku", "kamu", "kau", "dia", "mereka", "kita", "kami", "gue", "gw", "lu", "lo",
        "bro", "bang", "mas", "kak", "dek", "om", "pak", "bu", "si", "ke", "di", "ya", "yg",
        "the", "and", "for", "with", "that", "this", "from", "you", "your", "please", "call",
    ];
    let mut tokens = Vec::new();
    for raw in prompt.split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-') {
        let tok = raw.trim().to_ascii_lowercase();
        if tok.chars().count() < 2 || tok.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        if STOPWORDS.contains(&tok.as_str()) {
            continue;
        }
        if !tokens.contains(&tok) {
            tokens.push(tok);
            if tokens.len() >= 10 {
                break;
            }
        }
    }
    tokens
}

#[cfg(test)]
mod tests {
    use super::extract_member_query_tokens;

    #[test]
    fn extracts_member_query_tokens_skipping_stopwords() {
        let toks = extract_member_query_tokens("panggil @Bima trus suruh belajar CTF 123");
        assert_eq!(toks, vec!["bima", "belajar", "ctf"]);
    }
}
