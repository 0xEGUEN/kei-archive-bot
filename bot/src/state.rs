use std::{
    collections::{HashMap, VecDeque},
    env, fs,
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering},
        RwLock,
    },
    time::{Instant, SystemTime, UNIX_EPOCH},
};

use serde_json::{json, Value};
use tokio::sync::mpsc;

const MAX_LOG_LINES: usize = 80;
const STATE_FILE: &str = ".bin/state.json";

#[derive(Clone)]
pub struct Config {
    pub token: String,
    pub guild_id: Option<u64>,
    pub voice_channel_id: Option<u64>,
    pub self_mute: bool,
    pub self_deaf: bool,
    pub web_enabled: bool,
    pub web_port: u16,
    pub web_password: Option<String>,
    pub public_controls: bool,
    pub ytdlp_cookies: Option<String>,
    pub ytdlp_keep_binary: bool,
    pub owner_id: Option<u64>,
    pub default_presence: PresenceConfig,
}

#[derive(Clone, Debug)]
pub struct PresenceConfig {
    pub online_status: String,
    pub activity_type: u8,
    pub activity_text: String,
}

#[derive(Clone, Debug)]
pub enum BotCommand {
    JoinOrReconnect,
    Leave,
    SetTarget { guild_id: u64, channel_id: u64 },
    ToggleMute,
    SetMute(bool),
    ToggleDeaf,
    UpdatePresence(PresenceConfig),
}

#[derive(Clone, Debug)]
pub struct Track {
    pub title: String,
    pub author: String,
    pub thumbnail: Option<String>,
    pub webpage_url: String,
    pub stream_url: String,
    pub lazy_query: Option<String>,
    pub ext: String,
    pub duration_secs: Option<u64>,
    pub requested_by: String,
    pub requested_by_id: Option<u64>,
    pub user_agent: Option<String>,
}

#[derive(Clone, Debug)]
pub enum MusicCommand {
    Enqueue(Track),
    Back,
    Skip,
    Stop,
    TogglePause,
    Shuffle,
    CycleLoop,
    ToggleAutoplay,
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

#[derive(Default)]
struct SavedState {
    guild_id: Option<u64>,
    channel_id: Option<u64>,
    self_mute: Option<bool>,
    self_deaf: Option<bool>,
    online_status: Option<String>,
    activity_type: Option<u8>,
    activity_text: Option<String>,
}

fn load_saved_state() -> SavedState {
    let Ok(raw) = fs::read_to_string(STATE_FILE) else {
        return SavedState::default();
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return SavedState::default();
    };
    SavedState {
        guild_id: val
            .get("guild_id")
            .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok()))),
        channel_id: val
            .get("channel_id")
            .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok()))),
        self_mute: val.get("self_mute").and_then(Value::as_bool),
        self_deaf: val.get("self_deaf").and_then(Value::as_bool),
        online_status: val
            .get("online_status")
            .and_then(Value::as_str)
            .map(String::from),
        activity_type: val.get("activity_type").and_then(Value::as_u64).map(|v| v as u8),
        activity_text: val
            .get("activity_text")
            .and_then(Value::as_str)
            .map(String::from),
    }
}

pub struct AppState {
    pub config: Config,
    pub started_at: Instant,
    pub bot_username: RwLock<String>,
    pub bot_avatar_url: RwLock<Option<String>>,
    pub bot_id: RwLock<Option<u64>>,
    pub application_id: RwLock<Option<u64>>,
    pub target_guild_id: AtomicU64,
    pub target_channel_id: AtomicU64,
    pub self_mute: AtomicBool,
    pub self_deaf: AtomicBool,
    pub paused: AtomicBool,
    pub gateway_ping_ms: AtomicU64,
    pub voice_status: RwLock<VoiceStatus>,
    pub voice_channels: RwLock<HashMap<u64, Vec<VoiceChannelEntry>>>,
    pub guild_names: RwLock<HashMap<u64, String>>,
    pub guild_owners: RwLock<HashMap<u64, u64>>,
    pub guild_roles: RwLock<HashMap<u64, HashMap<u64, u64>>>,
    pub user_voice_channels: RwLock<HashMap<(u64, u64), u64>>,
    pub now_playing: RwLock<Option<Track>>,
    pub music_queue: RwLock<VecDeque<Track>>,
    pub music_history: RwLock<VecDeque<Track>>,
    pub music_paused: AtomicBool,
    pub loop_mode: AtomicU8, // 0 = Off, 1 = Track, 2 = Queue
    pub autoplay: AtomicBool,
    pub music_panel_channel_id: AtomicU64,
    pub music_panel_message_id: AtomicU64,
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

        let initial_status = if guild_id != 0 && channel_id != 0 {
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
            target_guild_id: AtomicU64::new(guild_id),
            target_channel_id: AtomicU64::new(channel_id),
            self_mute: AtomicBool::new(mute),
            self_deaf: AtomicBool::new(deaf),
            paused: AtomicBool::new(false),
            gateway_ping_ms: AtomicU64::new(0),
            voice_status: RwLock::new(initial_status),
            voice_channels: RwLock::new(HashMap::new()),
            guild_names: RwLock::new(HashMap::new()),
            guild_owners: RwLock::new(HashMap::new()),
            guild_roles: RwLock::new(HashMap::new()),
            user_voice_channels: RwLock::new(HashMap::new()),
            now_playing: RwLock::new(None),
            music_queue: RwLock::new(VecDeque::new()),
            music_history: RwLock::new(VecDeque::new()),
            music_paused: AtomicBool::new(false),
            loop_mode: AtomicU8::new(0),
            autoplay: AtomicBool::new(false),
            music_panel_channel_id: AtomicU64::new(0),
            music_panel_message_id: AtomicU64::new(0),
            presence: RwLock::new(presence),
            logs: RwLock::new(VecDeque::with_capacity(MAX_LOG_LINES)),
            cmd_tx,
            music_tx,
            opus_rx: tokio::sync::Mutex::new(opus_rx),
        }
    }

    pub fn get_presence(&self) -> PresenceConfig {
        self.presence
            .read()
            .map(|p| p.clone())
            .unwrap_or_else(|_| self.config.default_presence.clone())
    }

    pub fn persist_state(&self) {
        let gid = self.guild_id();
        let cid = self.channel_id();
        let p = self.get_presence();
        let data = json!({
            "guild_id": gid.map(|v| v.to_string()),
            "channel_id": cid.map(|v| v.to_string()),
            "self_mute": self.is_muted(),
            "self_deaf": self.is_deafened(),
            "online_status": p.online_status,
            "activity_type": p.activity_type,
            "activity_text": p.activity_text
        });
        if let Some(parent) = Path::new(STATE_FILE).parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::write(STATE_FILE, data.to_string());
    }

    pub fn log(&self, line: impl Into<String>) {
        let msg = line.into();
        println!("{msg}");
        let ts = format_utc_hms();
        let entry = format!("[{ts}] {msg}");
        if let Ok(mut logs) = self.logs.write() {
            if logs.len() >= MAX_LOG_LINES {
                logs.pop_front();
            }
            logs.push_back(entry);
        }
    }

    pub fn log_err(&self, line: impl Into<String>) {
        let msg = line.into();
        eprintln!("{msg}");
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

fn parse_bool_env(name: &str, default: bool) -> bool {
    match env::var(name) {
        Ok(val) => match val.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" | "y" => true,
            "false" | "0" | "no" | "n" => false,
            _ => default,
        },
        Err(_) => default,
    }
}

fn parse_optional_u64_env(name: &str) -> Result<Option<u64>, String> {
    match env::var(name) {
        Ok(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                trimmed
                    .parse::<u64>()
                    .map(Some)
                    .map_err(|_| format!("{name} '{trimmed}' must be a valid integer ID"))
            }
        }
        Err(_) => Ok(None),
    }
}

fn parse_port_env() -> u16 {
    for key in ["SERVER_PORT", "PORT", "WEB_PORT"] {
        if let Ok(raw) = env::var(key) {
            if let Ok(port) = raw.trim().parse::<u16>() {
                if port > 0 {
                    return port;
                }
            }
        }
    }
    8080
}

pub fn load_config() -> Result<Config, String> {
    let token = env::var("DISCORD_TOKEN")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "DISCORD_TOKEN is missing".to_string())?;

    let guild_id = parse_optional_u64_env("GUILD_ID")?;
    let voice_channel_id = parse_optional_u64_env("VOICE_CHANNEL_ID")?;

    let web_password = env::var("WEB_PASSWORD")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let ytdlp_cookies = env::var("YTDLP_COOKIES")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            if Path::new("cookies.txt").is_file() {
                Some("cookies.txt".to_string())
            } else {
                None
            }
        });

    let owner_id = parse_optional_u64_env("OWNER_ID")?;
    let online_status = env::var("BOT_ONLINE_STATUS")
        .ok()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| matches!(s.as_str(), "online" | "idle" | "dnd" | "invisible"))
        .unwrap_or_else(|| "online".to_string());
    let activity_type = env::var("BOT_STATUS_TYPE")
        .ok()
        .map(|s| parse_activity_type(&s))
        .unwrap_or(2); // 2 = Listening to
    let activity_text = env::var("BOT_STATUS_TEXT")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/voice | /play".to_string());

    Ok(Config {
        token,
        guild_id,
        voice_channel_id,
        self_mute: parse_bool_env("SELF_MUTE", true),
        self_deaf: parse_bool_env("SELF_DEAF", true),
        web_enabled: parse_bool_env("WEB_ENABLED", true),
        web_port: parse_port_env(),
        web_password,
        public_controls: parse_bool_env("PUBLIC_CONTROLS", false),
        ytdlp_cookies,
        ytdlp_keep_binary: parse_bool_env("YTDLP_KEEP_BINARY", false),
        owner_id,
        default_presence: PresenceConfig {
            online_status,
            activity_type,
            activity_text,
        },
    })
}

pub fn parse_activity_type(raw: &str) -> u8 {
    match raw.trim().to_ascii_lowercase().as_str() {
        "0" | "playing" | "play" => 0,
        "2" | "listening" | "listen" => 2,
        "3" | "watching" | "watch" => 3,
        "4" | "custom" => 4,
        "5" | "competing" | "compete" => 5,
        _ => 2,
    }
}

pub fn activity_type_label(t: u8) -> &'static str {
    match t {
        0 => "Playing",
        2 => "Listening to",
        3 => "Watching",
        4 => "Custom",
        5 => "Competing in",
        _ => "Listening to",
    }
}
