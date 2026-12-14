use std::{
    collections::VecDeque,
    env,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        RwLock,
    },
    time::{Instant, SystemTime, UNIX_EPOCH},
};

use tokio::sync::mpsc;

const MAX_LOG_LINES: usize = 80;

#[derive(Clone)]
pub struct Config {
    pub token: String,
    pub guild_id: u64,
    pub voice_channel_id: u64,
    pub self_mute: bool,
    pub self_deaf: bool,
    pub web_enabled: bool,
    pub web_port: u16,
    pub web_password: Option<String>,
    pub public_controls: bool,
}

#[derive(Clone, Debug)]
pub enum BotCommand {
    JoinOrReconnect,
    Leave,
    SetChannel(u64),
    ToggleMute,
    ToggleDeaf,
}

#[derive(Clone, Debug)]
pub struct VoiceChannelEntry {
    pub id: u64,
    pub name: String,
    pub kind: u8,
}

#[derive(Clone, Debug)]
pub enum VoiceStatus {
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
    pub bot_id: RwLock<Option<u64>>,
    pub application_id: RwLock<Option<u64>>,
    pub target_channel_id: AtomicU64,
    pub self_mute: AtomicBool,
    pub self_deaf: AtomicBool,
    pub paused: AtomicBool,
    pub gateway_ping_ms: AtomicU64,
    pub voice_status: RwLock<VoiceStatus>,
    pub voice_channels: RwLock<Vec<VoiceChannelEntry>>,
    pub logs: RwLock<VecDeque<String>>,
    pub cmd_tx: mpsc::UnboundedSender<BotCommand>,
}

impl AppState {
    pub fn new(config: Config, cmd_tx: mpsc::UnboundedSender<BotCommand>) -> Self {
        let ch = config.voice_channel_id;
        let mute = config.self_mute;
        let deaf = config.self_deaf;
        Self {
            config,
            started_at: Instant::now(),
            bot_username: RwLock::new("Starting...".to_string()),
            bot_id: RwLock::new(None),
            application_id: RwLock::new(None),
            target_channel_id: AtomicU64::new(ch),
            self_mute: AtomicBool::new(mute),
            self_deaf: AtomicBool::new(deaf),
            paused: AtomicBool::new(false),
            gateway_ping_ms: AtomicU64::new(0),
            voice_status: RwLock::new(VoiceStatus::Connecting),
            voice_channels: RwLock::new(Vec::new()),
            logs: RwLock::new(VecDeque::with_capacity(MAX_LOG_LINES)),
            cmd_tx,
        }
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
            .unwrap_or(VoiceStatus::Connecting)
    }

    pub fn channel_id(&self) -> u64 {
        self.target_channel_id.load(Ordering::Relaxed)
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

    pub fn channel_name(&self, id: u64) -> Option<String> {
        self.voice_channels
            .read()
            .ok()?
            .iter()
            .find(|c| c.id == id)
            .map(|c| c.name.clone())
    }

    pub fn send_cmd(&self, cmd: BotCommand) {
        let _ = self.cmd_tx.send(cmd);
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

    let guild_raw = env::var("GUILD_ID")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "GUILD_ID is missing".to_string())?;
    let guild_id: u64 = guild_raw
        .parse()
        .map_err(|_| format!("GUILD_ID '{guild_raw}' must be a valid integer ID"))?;

    let channel_raw = env::var("VOICE_CHANNEL_ID")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "VOICE_CHANNEL_ID is missing".to_string())?;
    let voice_channel_id: u64 = channel_raw
        .parse()
        .map_err(|_| format!("VOICE_CHANNEL_ID '{channel_raw}' must be a valid integer ID"))?;

    let web_password = env::var("WEB_PASSWORD")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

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
    })
}
