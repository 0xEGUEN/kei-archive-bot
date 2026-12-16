use std::{
    env, fs,
    path::Path,
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex,
    },
};

use serde_json::{json, Value};

pub const STATE_FILE: &str = ".bin/state.json";

static FILE_WRITE_LOCK: Mutex<()> = Mutex::new(());
static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Serializes atomic write-and-rename updates across tasks so `.tmp` paths never collide.
pub fn atomic_write_file(target: &str, contents: &str) {
    let _guard = FILE_WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(parent) = Path::new(target).parent() {
        let _ = fs::create_dir_all(parent);
    }
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = format!("{target}.{}.{seq}.tmp", std::process::id());
    if fs::write(&tmp, contents).is_ok() {
        if fs::rename(&tmp, target).is_err() {
            let _ = fs::remove_file(&tmp);
        }
    } else {
        let _ = fs::remove_file(&tmp);
    }
}

#[derive(Clone, Debug)]
pub struct PresenceConfig {
    pub online_status: String,
    pub activity_type: u8,
    pub activity_text: String,
}

#[derive(Clone, Debug)]
pub struct LavalinkNodeConfig {
    pub name: String,
    pub host: String,
    pub port: u16,
    pub password: String,
    pub secure: bool,
}

impl LavalinkNodeConfig {
    fn authority(&self) -> String {
        if (self.secure && self.port == 443) || (!self.secure && self.port == 80) {
            self.host.clone()
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    pub fn http_base(&self) -> String {
        let scheme = if self.secure { "https" } else { "http" };
        format!("{scheme}://{}", self.authority())
    }

    pub fn ws_url(&self) -> String {
        let scheme = if self.secure { "wss" } else { "ws" };
        format!("{scheme}://{}/v4/websocket", self.authority())
    }
}

#[derive(Clone, Debug)]
pub struct AiConfig {
    pub api_key: Option<String>,
    pub provider_name: String,
    pub base_url: String,
    pub model: String,
    pub system_prompt: String,
    pub channel_id: Option<u64>,
    pub enabled: bool,
    pub cooldown_secs: u64,
    pub max_tokens: u32,
    pub token_limit: Option<u64>,
}

#[derive(Clone, Debug, Default)]
pub struct AiUsagePersist {
    pub token_limit: Option<u64>,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
    pub request_count: u64,
}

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
    pub dm_enabled: bool,
    pub lavalink_nodes: Vec<LavalinkNodeConfig>,
    pub owner_id: Option<u64>,
    pub default_presence: PresenceConfig,
    pub ai: AiConfig,
}

#[derive(Default)]
pub struct SavedState {
    pub guild_id: Option<u64>,
    pub channel_id: Option<u64>,
    pub self_mute: Option<bool>,
    pub self_deaf: Option<bool>,
    pub paused: Option<bool>,
    pub public_controls: Option<bool>,
    pub auto_leave_empty: Option<bool>,
    pub dm_enabled: Option<bool>,
    pub default_volume: Option<u16>,
    pub online_status: Option<String>,
    pub activity_type: Option<u8>,
    pub activity_text: Option<String>,
    pub custom_lavalink_nodes: Vec<LavalinkNodeConfig>,
    pub ai_enabled: Option<bool>,
    pub ai_voice_enabled: Option<bool>,
    pub ai_model: Option<String>,
    pub ai_system_prompt: Option<String>,
    pub ai_channel_id: Option<u64>,
    pub ai_token_limit: Option<u64>,
    pub ai_prompt_tokens: u64,
    pub ai_completion_tokens: u64,
    pub ai_total_tokens: u64,
    pub ai_request_count: u64,
}

pub fn load_saved_state() -> SavedState {
    let Ok(raw) = fs::read_to_string(STATE_FILE) else {
        return SavedState::default();
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return SavedState::default();
    };

    let custom_lavalink_nodes = val
        .get("custom_lavalink_nodes")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    let host = item.get("host").and_then(Value::as_str)?.trim().to_string();
                    let port = item
                        .get("port")
                        .and_then(Value::as_u64)
                        .and_then(|p| u16::try_from(p).ok())
                        .filter(|&p| p > 0)?;
                    let password = item.get("password").and_then(Value::as_str)?.to_string();
                    let secure = item
                        .get("secure")
                        .and_then(Value::as_bool)
                        .unwrap_or(port == 443);
                    let name = item
                        .get("name")
                        .and_then(Value::as_str)
                        .map(|s| s.to_string())
                        .unwrap_or_else(|| format!("custom-{host}:{port}"));
                    if host.is_empty() || password.is_empty() {
                        return None;
                    }
                    Some(LavalinkNodeConfig {
                        name,
                        host,
                        port,
                        password,
                        secure,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    SavedState {
        guild_id: val
            .get("guild_id")
            .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok()))),
        channel_id: val
            .get("channel_id")
            .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok()))),
        self_mute: val.get("self_mute").and_then(Value::as_bool),
        self_deaf: val.get("self_deaf").and_then(Value::as_bool),
        paused: val.get("paused").and_then(Value::as_bool),
        public_controls: val.get("public_controls").and_then(Value::as_bool),
        auto_leave_empty: val.get("auto_leave_empty").and_then(Value::as_bool),
        dm_enabled: val.get("dm_enabled").and_then(Value::as_bool),
        default_volume: val
            .get("default_volume")
            .and_then(Value::as_u64)
            .map(|v| v.clamp(10, 150) as u16),
        online_status: val
            .get("online_status")
            .and_then(Value::as_str)
            .map(String::from),
        activity_type: val
            .get("activity_type")
            .and_then(Value::as_u64)
            .map(|v| v as u8),
        activity_text: val
            .get("activity_text")
            .and_then(Value::as_str)
            .map(String::from),
        custom_lavalink_nodes,
        ai_enabled: val.get("ai_enabled").and_then(Value::as_bool),
        ai_voice_enabled: val.get("ai_voice_enabled").and_then(Value::as_bool),
        ai_model: val
            .get("ai_model")
            .and_then(Value::as_str)
            .map(String::from),
        ai_system_prompt: val
            .get("ai_system_prompt")
            .and_then(Value::as_str)
            .map(String::from),
        ai_channel_id: val
            .get("ai_channel_id")
            .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok()))),
        ai_token_limit: val
            .get("ai_token_limit")
            .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
            .filter(|&v| v > 0),
        ai_prompt_tokens: val
            .get("ai_prompt_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        ai_completion_tokens: val
            .get("ai_completion_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        ai_total_tokens: val
            .get("ai_total_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        ai_request_count: val
            .get("ai_request_count")
            .and_then(Value::as_u64)
            .unwrap_or(0),
    }
}

#[allow(clippy::too_many_arguments)]
pub fn write_saved_state(
    guild_id: Option<u64>,
    channel_id: Option<u64>,
    self_mute: bool,
    self_deaf: bool,
    paused: bool,
    public_controls: bool,
    auto_leave_empty: bool,
    dm_enabled: bool,
    default_volume: u16,
    presence: &PresenceConfig,
    custom_nodes: &[LavalinkNodeConfig],
    ai_enabled: bool,
    ai_voice_enabled: bool,
    ai_model: &str,
    ai_system_prompt: &str,
    ai_channel_id: Option<u64>,
    ai_usage: &AiUsagePersist,
) {
    let nodes_json: Vec<Value> = custom_nodes
        .iter()
        .map(|n| {
            json!({
                "name": n.name,
                "host": n.host,
                "port": n.port,
                "password": n.password,
                "secure": n.secure
            })
        })
        .collect();
    let data = json!({
        "guild_id": guild_id.map(|v| v.to_string()),
        "channel_id": channel_id.map(|v| v.to_string()),
        "self_mute": self_mute,
        "self_deaf": self_deaf,
        "paused": paused,
        "public_controls": public_controls,
        "auto_leave_empty": auto_leave_empty,
        "dm_enabled": dm_enabled,
        "default_volume": default_volume,
        "online_status": presence.online_status,
        "activity_type": presence.activity_type,
        "activity_text": presence.activity_text,
        "custom_lavalink_nodes": nodes_json,
        "ai_enabled": ai_enabled,
        "ai_voice_enabled": ai_voice_enabled,
        "ai_model": ai_model,
        "ai_system_prompt": ai_system_prompt,
        "ai_channel_id": ai_channel_id.map(|v| v.to_string()),
        "ai_token_limit": ai_usage.token_limit,
        "ai_prompt_tokens": ai_usage.prompt_tokens,
        "ai_completion_tokens": ai_usage.completion_tokens,
        "ai_total_tokens": ai_usage.total_tokens,
        "ai_request_count": ai_usage.request_count
    });
    atomic_write_file(STATE_FILE, &data.to_string());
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

fn parse_lavalink_nodes_env() -> Vec<LavalinkNodeConfig> {
    let mut nodes = Vec::new();

    if let Ok(raw) = env::var("LAVALINK_NODES") {
        for (idx, item) in raw.split(',').enumerate() {
            let trimmed = item.trim();
            if trimmed.is_empty() {
                continue;
            }
            // Format: host:port:password[:secure]
            let parts: Vec<&str> = trimmed.split(':').collect();
            if parts.len() >= 3 {
                let host = parts[0].trim();
                let port = parts[1].trim().parse::<u16>().unwrap_or(2333);
                let last_lower = parts
                    .last()
                    .unwrap_or(&"")
                    .trim()
                    .to_ascii_lowercase();
                let has_explicit_secure = parts.len() >= 4
                    && matches!(
                        last_lower.as_str(),
                        "true" | "false" | "1" | "0" | "ssl" | "tls" | "yes" | "no"
                    );
                let secure = if has_explicit_secure {
                    matches!(last_lower.as_str(), "true" | "1" | "ssl" | "tls" | "yes")
                } else {
                    port == 443
                };
                let pass_end = if has_explicit_secure {
                    parts.len() - 1
                } else {
                    parts.len()
                };
                let password = parts[2..pass_end].join(":");
                if !host.is_empty() && !password.is_empty() {
                    nodes.push(LavalinkNodeConfig {
                        name: format!("custom-{}-{host}", idx + 1),
                        host: host.to_string(),
                        port,
                        password,
                        secure,
                    });
                }
            }
        }
    }

    if let Ok(host) = env::var("LAVALINK_HOST") {
        let host = host.trim();
        if !host.is_empty() {
            let port = env::var("LAVALINK_PORT")
                .ok()
                .and_then(|s| s.trim().parse::<u16>().ok())
                .unwrap_or(2333);
            let password = env::var("LAVALINK_PASSWORD")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "youshallnotpass".to_string());
            let secure = parse_bool_env("LAVALINK_SECURE", port == 443);
            nodes.push(LavalinkNodeConfig {
                name: format!("env-{host}"),
                host: host.to_string(),
                port,
                password,
                secure,
            });
        }
    }

    nodes
}

fn load_ai_config() -> Result<AiConfig, String> {
    let api_key = env::var("AI_API_KEY")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let (default_provider, default_base, default_model) = match api_key.as_deref() {
        Some(k) if k.starts_with("AIza") => (
            "Google Gemini",
            "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions",
            "gemini-2.5-flash",
        ),
        Some(k) if k.starts_with("gsk_") => (
            "Groq",
            "https://api.groq.com/openai/v1/chat/completions",
            "llama-3.3-70b-versatile",
        ),
        Some(k) if k.starts_with("sk-or-") => (
            "OpenRouter",
            "https://openrouter.ai/api/v1/chat/completions",
            "meta-llama/llama-3.3-70b-instruct:free",
        ),
        _ => (
            "OpenAI-Compatible",
            "https://api.openai.com/v1/chat/completions",
            "gpt-4o-mini",
        ),
    };

    let custom_base = env::var("AI_BASE_URL")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty());

    let (provider_name, base_url, provider_default_model) = if let Some(b) = custom_base {
        let endpoint = if b.ends_with("/chat/completions") {
            b
        } else {
            format!("{b}/chat/completions")
        };
        let (label, fallback_model) = if endpoint.contains("kamihub.my.id") {
            ("KamiHub", "deep/deepseek-v4.1-flash")
        } else if endpoint.contains("generativelanguage.googleapis.com") {
            ("Google Gemini", "gemini-2.5-flash")
        } else if endpoint.contains("groq.com") {
            ("Groq", "llama-3.3-70b-versatile")
        } else if endpoint.contains("openrouter.ai") {
            ("OpenRouter", "meta-llama/llama-3.3-70b-instruct:free")
        } else if endpoint.contains("deepseek.com") {
            ("DeepSeek", "deepseek-chat")
        } else if endpoint.contains("openai.com") {
            ("OpenAI", "gpt-4o-mini")
        } else {
            ("Custom OpenAI-Compatible", default_model)
        };
        (label.to_string(), endpoint, fallback_model)
    } else {
        (
            default_provider.to_string(),
            default_base.to_string(),
            default_model,
        )
    };

    let model = env::var("AI_MODEL")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| provider_default_model.to_string());

    let system_prompt = env::var("AI_SYSTEM_PROMPT")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            "Kamu adalah Kei, asisten AI sekaligus bot musik Discord yang ramah, santai, cerdas, dan helpful. Jawab ringkas, natural dalam Bahasa Indonesia (kecuali user pakai bahasa lain), dan gunakan format Discord Markdown seperlunya."
                .to_string()
        });

    let channel_id = parse_optional_u64_env("AI_CHANNEL_ID")?;
    let enabled = parse_bool_env("AI_ENABLED", api_key.is_some());
    let cooldown_secs = env::var("AI_COOLDOWN_SECS")
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(4)
        .clamp(1, 60);
    let max_tokens = env::var("AI_MAX_TOKENS")
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(650)
        .clamp(64, 4096);
    let token_limit = parse_optional_u64_env("AI_TOKEN_LIMIT")?.filter(|&v| v > 0);

    Ok(AiConfig {
        api_key,
        provider_name,
        base_url,
        model,
        system_prompt,
        channel_id,
        enabled,
        cooldown_secs,
        max_tokens,
        token_limit,
    })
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

    let lavalink_nodes = parse_lavalink_nodes_env();

    let owner_id = parse_optional_u64_env("OWNER_ID")?;
    let online_status = env::var("BOT_ONLINE_STATUS")
        .ok()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| matches!(s.as_str(), "online" | "idle" | "dnd" | "invisible"))
        .unwrap_or_else(|| "online".to_string());
    let activity_type = env::var("BOT_STATUS_TYPE")
        .ok()
        .map(|s| parse_activity_type(&s))
        .unwrap_or(2);
    let activity_text = env::var("BOT_STATUS_TEXT")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/voice | /play".to_string());

    let ai = load_ai_config()?;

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
        dm_enabled: parse_bool_env("DM_ENABLED", true),
        lavalink_nodes,
        owner_id,
        default_presence: PresenceConfig {
            online_status,
            activity_type,
            activity_text,
        },
        ai,
    })
}
