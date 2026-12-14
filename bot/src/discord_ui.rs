use std::{sync::Arc, time::Duration};

use reqwest::Client;
use serde_json::{json, Value};

use crate::{
    music,
    state::{
        activity_type_label, format_duration, format_track_duration, parse_activity_type, AppState,
        BotCommand, MusicCommand, PresenceConfig, VoiceChannelEntry, VoiceStatus,
    },
};

const DISCORD_API: &str = "https://discord.com/api/v10";

// ADMINISTRATOR (1<<3) | MANAGE_CHANNELS (1<<4) | MANAGE_GUILD (1<<5) | MOVE_MEMBERS (1<<24)
const ALLOWED_PERMS_MASK: u64 = (1 << 3) | (1 << 4) | (1 << 5) | (1 << 24);

pub fn build_http_client() -> Client {
    Client::builder()
        .timeout(Duration::from_secs(20))
        .user_agent("kei-archive-bot/1.0")
        .build()
        .expect("Failed to create HTTP client")
}

pub fn guild_commands_schema() -> Value {
    json!([
        {
            "name": "voice",
            "description": "Buka menu kontrol Always-On Voice & Music Bot",
            "type": 1
        },
        {
            "name": "play",
            "description": "Putar musik dari judul, YouTube, YouTube Music, atau Spotify",
            "type": 1,
            "options": [
                {
                    "name": "query",
                    "description": "Judul lagu, link YouTube / YouTube Music, atau link Spotify",
                    "type": 3,
                    "required": true
                }
            ]
        },
        {
            "name": "skip",
            "description": "Lewati lagu yang sedang diputar",
            "type": 1
        },
        {
            "name": "stop",
            "description": "Hentikan musik & kosongkan antrean (tetap stay di voice)",
            "type": 1
        },
        {
            "name": "queue",
            "description": "Lihat lagu yang sedang diputar & antrean musik",
            "type": 1
        },
        {
            "name": "status",
            "description": "[Admin/Owner] Ubah custom status bot (Listening to / Playing / Watching)",
            "type": 1,
            "options": [
                {
                    "name": "text",
                    "description": "Teks status (contoh: /voice | /play atau m!help)",
                    "type": 3,
                    "required": true
                },
                {
                    "name": "type",
                    "description": "Jenis aktivitas (default: Listening to)",
                    "type": 3,
                    "required": false,
                    "choices": [
                        { "name": "Listening to", "value": "listening" },
                        { "name": "Playing", "value": "playing" },
                        { "name": "Watching", "value": "watching" },
                        { "name": "Competing in", "value": "competing" },
                        { "name": "Custom", "value": "custom" }
                    ]
                },
                {
                    "name": "online",
                    "description": "Status online bot (default: online)",
                    "type": 3,
                    "required": false,
                    "choices": [
                        { "name": "Online (Hijau)", "value": "online" },
                        { "name": "Idle (Kuning)", "value": "idle" },
                        { "name": "Do Not Disturb (Merah)", "value": "dnd" },
                        { "name": "Invisible (Abu-abu)", "value": "invisible" }
                    ]
                }
            ]
        }
    ])
}

async fn put_json_with_retry(
    http: &Client,
    token: &str,
    url: &str,
    body: &Value,
) -> Result<reqwest::Response, String> {
    for attempt in 0..3 {
        let resp = http
            .put(url)
            .header("Authorization", format!("Bot {token}"))
            .json(body)
            .send()
            .await
            .map_err(|e| format!("HTTP error: {e}"))?;

        if resp.status().as_u16() == 429 && attempt < 2 {
            let wait_secs = resp
                .json::<Value>()
                .await
                .ok()
                .and_then(|v| v.get("retry_after").and_then(Value::as_f64))
                .unwrap_or(2.0)
                .clamp(0.5, 10.0);
            tokio::time::sleep(Duration::from_secs_f64(wait_secs + 0.2)).await;
            continue;
        }

        return Ok(resp);
    }

    Err("Rate limited after retries".to_string())
}

pub async fn clear_global_commands(
    http: &Client,
    state: &Arc<AppState>,
    app_id: u64,
) -> Result<(), String> {
    let url = format!("{DISCORD_API}/applications/{app_id}/commands");
    let resp = put_json_with_retry(http, &state.config.token, &url, &json!([])).await?;

    if resp.status().is_success() {
        state.log("[Discord UI] Cleared stale global slash commands.");
        Ok(())
    } else {
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        Err(format!("Clear global commands failed ({status}): {text}"))
    }
}

pub async fn register_guild_commands(
    http: &Client,
    state: &Arc<AppState>,
    app_id: u64,
    guild_id: u64,
) {
    let url = format!("{DISCORD_API}/applications/{app_id}/guilds/{guild_id}/commands");
    let body = guild_commands_schema();

    match put_json_with_retry(http, &state.config.token, &url, &body).await {
        Ok(resp) if resp.status().is_success() => {
            state.log(format!(
                "[Discord UI] Slash commands (/voice, /play, /skip, /stop, /queue, /status) synced on guild {guild_id}."
            ));
        }
        Ok(resp) => {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            state.log_err(format!(
                "[Discord UI] Failed to register commands on {guild_id} ({status}): {text}"
            ));
        }
        Err(err) => {
            state.log_err(format!("[Discord UI] Error registering commands: {err}"));
        }
    }
}

pub async fn reset_and_resync_commands(
    http: &Client,
    state: &Arc<AppState>,
    only_guild: Option<u64>,
) -> Result<usize, String> {
    let app_id = state
        .application_id
        .read()
        .ok()
        .and_then(|g| *g)
        .ok_or_else(|| "Application ID belum tersedia (bot belum login).".to_string())?;

    if let Err(err) = clear_global_commands(http, state, app_id).await {
        state.log_err(format!("[Discord UI] {err}"));
    }

    let guild_ids: Vec<u64> = match only_guild {
        Some(gid) => vec![gid],
        None => state
            .guild_names
            .read()
            .map(|m| m.keys().copied().collect())
            .unwrap_or_default(),
    };

    if guild_ids.is_empty() {
        return Err("Bot belum terdeteksi di server manapun.".to_string());
    }

    // Discord PUT /guilds/{id}/commands is ALREADY an atomic bulk overwrite:
    // it removes any old/deleted commands and registers the exact latest list in one call
    // without leaving the guild empty or hitting a 429 rate limit on a 2nd PUT.
    let body = guild_commands_schema();
    let mut synced = 0usize;
    let mut last_err: Option<String> = None;

    for gid in guild_ids {
        let url = format!("{DISCORD_API}/applications/{app_id}/guilds/{gid}/commands");
        match put_json_with_retry(http, &state.config.token, &url, &body).await {
            Ok(resp) if resp.status().is_success() => {
                synced += 1;
                state.log(format!(
                    "[Discord UI] Atomic bulk-synced all slash commands on guild {gid}."
                ));
            }
            Ok(resp) => {
                let status = resp.status();
                let text = resp.text().await.unwrap_or_default();
                let msg = format!("Guild {gid} gagal ({status}): {text}");
                state.log_err(format!("[Discord UI] {msg}"));
                last_err = Some(msg);
            }
            Err(err) => {
                let msg = format!("Guild {gid} error: {err}");
                state.log_err(format!("[Discord UI] {msg}"));
                last_err = Some(msg);
            }
        }
    }

    if synced == 0 {
        if let Some(err) = last_err {
            return Err(err);
        }
    }

    Ok(synced)
}

pub async fn refresh_guild_voice_channels(http: &Client, state: &Arc<AppState>, guild_id: u64) {
    let url = format!("{DISCORD_API}/guilds/{guild_id}/channels");
    let Ok(resp) = http
        .get(&url)
        .header("Authorization", format!("Bot {}", state.config.token))
        .send()
        .await
    else {
        return;
    };

    if !resp.status().is_success() {
        return;
    }

    let Ok(Value::Array(items)) = resp.json::<Value>().await else {
        return;
    };

    store_voice_channels_from_slice(state, guild_id, &items);
}

pub fn store_voice_channels_from_slice(state: &AppState, guild_id: u64, items: &[Value]) {
    let mut channels: Vec<(i64, VoiceChannelEntry)> = items
        .iter()
        .filter_map(|item| {
            let kind = item.get("type").and_then(Value::as_u64)? as u8;
            if kind != 2 && kind != 13 {
                return None;
            }
            let id = item.get("id").and_then(Value::as_str)?.parse::<u64>().ok()?;
            let name = item
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("voice")
                .to_string();
            let pos = item.get("position").and_then(Value::as_i64).unwrap_or(0);
            Some((
                pos,
                VoiceChannelEntry {
                    guild_id,
                    id,
                    name,
                    kind,
                },
            ))
        })
        .collect();

    channels.sort_by_key(|(pos, _)| *pos);
    let list: Vec<VoiceChannelEntry> = channels.into_iter().map(|(_, c)| c).collect();

    if let Ok(mut guard) = state.voice_channels.write() {
        guard.insert(guild_id, list);
    }
}

async fn verify_voice_channel(
    http: &Client,
    state: &AppState,
    channel_id: u64,
) -> Option<(u64, u8)> {
    if let Some(gid) = state.find_voice_channel_guild(channel_id) {
        return Some((gid, 2));
    }

    let url = format!("{DISCORD_API}/channels/{channel_id}");
    let resp = http
        .get(&url)
        .header("Authorization", format!("Bot {}", state.config.token))
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let val = resp.json::<Value>().await.ok()?;
    let kind = val.get("type").and_then(Value::as_u64)? as u8;
    let gid = val
        .get("guild_id")
        .and_then(Value::as_str)?
        .parse::<u64>()
        .ok()?;
    Some((gid, kind))
}

pub fn build_queue_embed(state: &AppState) -> Value {
    let now = state.current_track();
    let queue = state.queue_snapshot();
    let paused = state.is_music_paused();

    let mut desc = String::new();
    match now {
        Some(t) => {
            let icon = if paused { "⏸️" } else { "🎶" };
            let dur = format_track_duration(t.duration_secs);
            desc.push_str(&format!(
                "**Sedang Diputar:**\n{icon} [{}]({}) `({})` — req: {}\n\n",
                t.title, t.webpage_url, dur, t.requested_by
            ));
        }
        None => {
            desc.push_str("**Sedang Diputar:** *Tidak ada musik*\n\n");
        }
    }

    if queue.is_empty() {
        desc.push_str("**Antrean:** *Kosong*");
    } else {
        desc.push_str(&format!("**Antrean ({} lagu):**\n", queue.len()));
        for (i, t) in queue.iter().take(10).enumerate() {
            let dur = format_track_duration(t.duration_secs);
            desc.push_str(&format!(
                "`{}.` [{}]({}) `({})`\n",
                i + 1,
                t.title,
                t.webpage_url,
                dur
            ));
        }
        if queue.len() > 10 {
            desc.push_str(&format!("*...dan {} lagu lainnya*", queue.len() - 10));
        }
    }

    json!({
        "embeds": [
            {
                "title": "🎵 Antrean Musik",
                "color": 0x5865F2u32,
                "description": desc
            }
        ]
    })
}

pub fn build_music_panel(state: &AppState) -> Value {
    let now = state.current_track();
    let queue_len = state.queue_snapshot().len();
    let has_history = state.has_history();
    let paused = state.is_music_paused();
    let loop_mode = state.loop_mode();
    let loop_label = state.loop_mode_label();
    let autoplay = state.is_autoplay();
    let bot_icon = state.bot_avatar_url.read().ok().and_then(|g| g.clone());

    let mut author_obj = json!({ "name": "MUSIC PANEL" });
    if let Some(icon) = bot_icon {
        author_obj["icon_url"] = json!(icon);
    }

    let has_music = now.is_some();
    let (embed, thumb) = match now {
        Some(t) => {
            let req_display = match t.requested_by_id {
                Some(uid) => format!("<@{uid}>"),
                None => format!("`{}`", t.requested_by),
            };
            let dur = format_track_duration(t.duration_secs);
            let status_note = if paused { "⏸️ Paused • " } else { "" };
            let footer_text = format!(
                "{status_note}Loop: {loop_label} • AutoPlay: {} • Antrean: {queue_len} lagu",
                if autoplay { "On" } else { "Off" }
            );

            let e = json!({
                "author": author_obj,
                "color": if paused { 0xF1C40Fu32 } else { 0x2B2D31u32 },
                "description": format!("💿 [`{}`]({})", t.title.replace('`', "'"), t.webpage_url),
                "fields": [
                    {
                        "name": "👤 Requested By",
                        "value": req_display,
                        "inline": true
                    },
                    {
                        "name": "⏱️ Music Duration",
                        "value": format!("`{dur}`"),
                        "inline": true
                    },
                    {
                        "name": "🎤 Music Author",
                        "value": format!("`{}`", t.author.replace('`', "'")),
                        "inline": true
                    }
                ],
                "footer": { "text": footer_text }
            });
            (e, t.thumbnail)
        }
        None => {
            let e = json!({
                "author": author_obj,
                "color": 0x2B2D31u32,
                "description": "💿 *Tidak ada lagu yang sedang diputar.*\nPakai `/play <judul / link YouTube / YT Music / Spotify>` untuk mulai memutar musik!",
                "footer": {
                    "text": format!(
                        "Loop: {loop_label} • AutoPlay: {} • Antrean: {queue_len} lagu",
                        if autoplay { "On" } else { "Off" }
                    )
                }
            });
            (e, None)
        }
    };

    let mut embed = embed;
    if let Some(url) = thumb {
        embed["thumbnail"] = json!({ "url": url });
    }

    let loop_style = if loop_mode > 0 { 1 } else { 2 };
    let autoplay_style = if autoplay { 3 } else { 2 };

    json!({
        "embeds": [embed],
        "components": [
            {
                "type": 1,
                "components": [
                    {
                        "type": 2,
                        "style": 2,
                        "label": "⏮️ Back",
                        "custom_id": "mp:back",
                        "disabled": !has_history
                    },
                    {
                        "type": 2,
                        "style": if paused { 3 } else { 2 },
                        "label": if paused { "▶️ Resume" } else { "⏸️ Pause" },
                        "custom_id": "mp:pause",
                        "disabled": !has_music
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": "⏭️ Skip",
                        "custom_id": "mp:skip",
                        "disabled": !has_music
                    },
                    {
                        "type": 2,
                        "style": 4,
                        "label": "⏹️ Stop",
                        "custom_id": "mp:stop",
                        "disabled": !has_music && queue_len == 0
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": "🔃 Refresh",
                        "custom_id": "mp:refresh"
                    }
                ]
            },
            {
                "type": 1,
                "components": [
                    {
                        "type": 2,
                        "style": 2,
                        "label": "🔀 Shuffle",
                        "custom_id": "mp:shuffle",
                        "disabled": queue_len < 2
                    },
                    {
                        "type": 2,
                        "style": loop_style,
                        "label": format!("🔁 Loop: {loop_label}"),
                        "custom_id": "mp:loop"
                    },
                    {
                        "type": 2,
                        "style": autoplay_style,
                        "label": if autoplay { "♾️ AutoPlay: On" } else { "♾️ AutoPlay" },
                        "custom_id": "mp:autoplay"
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": format!("📜 Playlist ({queue_len})"),
                        "custom_id": "mp:queue"
                    }
                ]
            }
        ]
    })
}

pub async fn sync_music_panel(http: &Client, state: &Arc<AppState>) {
    let Some((ch_id, msg_id)) = state.music_panel_target() else {
        return;
    };
    let url = format!("{DISCORD_API}/channels/{ch_id}/messages/{msg_id}");
    let payload = build_music_panel(state);
    let _ = http
        .patch(&url)
        .header("Authorization", format!("Bot {}", state.config.token))
        .json(&payload)
        .send()
        .await;
}

pub fn build_panel_message(state: &AppState) -> Value {
    let channel_opt = state.channel_id();
    let muted = state.is_muted();
    let deafened = state.is_deafened();
    let paused = state.is_paused();
    let has_target = state.target().is_some();
    let uptime = format_duration(state.uptime_secs());
    let ping_str = state
        .ping_ms()
        .map(|ms| format!("`{ms} ms`"))
        .unwrap_or_else(|| "`...`".to_string());

    let now_playing = state.current_track();
    let queue_len = state.queue_snapshot().len();
    let music_paused = state.is_music_paused();
    let has_music = now_playing.is_some();

    let (status_label, color, detail) = match state.get_status() {
        VoiceStatus::Idle => (
            "⚪ Standby (Belum Pilih Channel)".to_string(),
            0x5865F2u32,
            "Pilih voice channel di dropdown bawah atau tag `@Bot #nama-voice`!".to_string(),
        ),
        VoiceStatus::Connected {
            endpoint,
            dave_version,
        } => (
            "🟢 Connected (Always-On)".to_string(),
            0x2ECC71u32,
            format!("DAVE v{dave_version} • `{endpoint}`"),
        ),
        VoiceStatus::Connecting => (
            "🟡 Connecting...".to_string(),
            0xF1C40Fu32,
            "Menghubungkan ke Voice Gateway...".to_string(),
        ),
        VoiceStatus::Paused => (
            "⏸️ Paused (Left Voice)".to_string(),
            0x95A5A6u32,
            "Auto-rejoin dijeda sementara".to_string(),
        ),
        VoiceStatus::Disconnected { reason } => (
            "🔴 Disconnected (Auto-Reconnecting)".to_string(),
            0xE74C3Cu32,
            reason,
        ),
    };

    let channel_display = channel_opt
        .map(|id| format!("<#{id}>"))
        .unwrap_or_else(|| "*Belum dipilih*".to_string());

    let audio_label = format!(
        "{} • {}",
        if muted { "🔇 Muted" } else { "🎙️ Unmuted" },
        if deafened { "🎧 Deafened" } else { "🔊 Undeafened" }
    );

    let music_display = match now_playing {
        Some(t) => {
            let icon = if music_paused { "⏸️" } else { "🎵" };
            let dur = format_track_duration(t.duration_secs);
            if queue_len > 0 {
                format!("{icon} [{}]({}) `({dur})` • +{queue_len} antrean", t.title, t.webpage_url)
            } else {
                format!("{icon} [{}]({}) `({dur})`", t.title, t.webpage_url)
            }
        }
        None => "*Tidak ada musik — pakai `/play <judul>` atau `@Bot play <judul>`*".to_string(),
    };

    let join_label = if paused || !has_target {
        "▶️ Join"
    } else {
        "🔄 Reconnect"
    };
    let join_style = if paused || !has_target { 3 } else { 1 };

    let mut components = vec![
        json!({
            "type": 1,
            "components": [
                {
                    "type": 2,
                    "style": join_style,
                    "label": join_label,
                    "custom_id": "voice:join",
                    "disabled": !has_target
                },
                {
                    "type": 2,
                    "style": 4,
                    "label": "⏹️ Leave",
                    "custom_id": "voice:leave",
                    "disabled": paused || !has_target
                },
                {
                    "type": 2,
                    "style": 2,
                    "label": if muted { "🎙️ Unmute" } else { "🔇 Mute" },
                    "custom_id": "voice:mute"
                },
                {
                    "type": 2,
                    "style": 2,
                    "label": if deafened { "🔊 Undeafen" } else { "🎧 Deafen" },
                    "custom_id": "voice:deaf"
                },
                {
                    "type": 2,
                    "style": 2,
                    "label": "🔃 Refresh",
                    "custom_id": "voice:refresh"
                }
            ]
        }),
        json!({
            "type": 1,
            "components": [
                {
                    "type": 2,
                    "style": 2,
                    "label": if music_paused { "▶️ Resume Musik" } else { "⏸️ Pause Musik" },
                    "custom_id": "music:pause",
                    "disabled": !has_music
                },
                {
                    "type": 2,
                    "style": 1,
                    "label": "⏭️ Skip",
                    "custom_id": "music:skip",
                    "disabled": !has_music
                },
                {
                    "type": 2,
                    "style": 4,
                    "label": "⏹️ Stop Musik",
                    "custom_id": "music:stop",
                    "disabled": !has_music && queue_len == 0
                }
            ]
        }),
        json!({
            "type": 1,
            "components": [
                {
                    "type": 8,
                    "custom_id": "voice:channel",
                    "placeholder": "Pilih voice channel untuk join / pindah...",
                    "channel_types": [2, 13],
                    "min_values": 1,
                    "max_values": 1
                }
            ]
        }),
    ];

    // Keep components valid (max 5 rows)
    components.truncate(5);

    json!({
        "embeds": [
            {
                "title": "🎧 Always-On Voice & Music Panel",
                "color": color,
                "fields": [
                    {
                        "name": "Status",
                        "value": status_label,
                        "inline": true
                    },
                    {
                        "name": "Voice Channel",
                        "value": channel_display,
                        "inline": true
                    },
                    {
                        "name": "Audio State",
                        "value": audio_label,
                        "inline": true
                    },
                    {
                        "name": "Uptime",
                        "value": format!("`{uptime}`"),
                        "inline": true
                    },
                    {
                        "name": "Ping",
                        "value": ping_str,
                        "inline": true
                    },
                    {
                        "name": "Now Playing",
                        "value": music_display,
                        "inline": false
                    },
                    {
                        "name": "Detail",
                        "value": detail,
                        "inline": false
                    }
                ],
                "footer": {
                    "text": "Pakai /play <judul>, /skip, /stop, /queue atau @Bot #nama-voice"
                }
            }
        ],
        "components": components
    })
}

fn user_is_owner_or_admin(state: &AppState, interaction: &Value) -> bool {
    let uid = interaction
        .pointer("/member/user/id")
        .or_else(|| interaction.pointer("/user/id"))
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok());

    if let Some(owner_id) = state.config.owner_id {
        return uid == Some(owner_id);
    }

    // Fallback when OWNER_ID is not set in .env: Administrator permission (1 << 3)
    interaction
        .pointer("/member/permissions")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok())
        .map(|p| (p & (1 << 3)) != 0)
        .unwrap_or(false)
}

fn user_can_control_interaction(state: &AppState, interaction: &Value) -> bool {
    if state.config.public_controls {
        return true;
    }
    let Some(perms_str) = interaction
        .pointer("/member/permissions")
        .and_then(Value::as_str)
    else {
        return false;
    };
    let Ok(perms) = perms_str.parse::<u64>() else {
        return false;
    };
    (perms & ALLOWED_PERMS_MASK) != 0
}

fn user_can_control_message(state: &AppState, guild_id: u64, msg: &Value) -> bool {
    if state.config.public_controls {
        return true;
    }
    let author_id = msg
        .pointer("/author/id")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok());

    if let (Some(aid), Ok(owners)) = (author_id, state.guild_owners.read()) {
        if owners.get(&guild_id).copied() == Some(aid) {
            return true;
        }
    }

    let Ok(all_roles) = state.guild_roles.read() else {
        return false;
    };
    let Some(guild_role_map) = all_roles.get(&guild_id) else {
        return false;
    };

    let mut effective_perms = guild_role_map.get(&guild_id).copied().unwrap_or(0);
    if let Some(member_roles) = msg.pointer("/member/roles").and_then(Value::as_array) {
        for r in member_roles {
            if let Some(rid) = r.as_str().and_then(|s| s.parse::<u64>().ok()) {
                if let Some(&rp) = guild_role_map.get(&rid) {
                    effective_perms |= rp;
                }
            }
        }
    }

    (effective_perms & ALLOWED_PERMS_MASK) != 0
}

async fn send_interaction_callback(
    http: &Client,
    interaction_id: &str,
    interaction_token: &str,
    payload: Value,
) -> Result<(), String> {
    let url = format!("{DISCORD_API}/interactions/{interaction_id}/{interaction_token}/callback");
    let resp = http
        .post(&url)
        .json(&payload)
        .send()
        .await
        .map_err(|e| format!("Interaction callback request error: {e}"))?;

    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(format!("Interaction callback failed ({status}): {body}"));
    }

    Ok(())
}

async fn edit_original_interaction(
    http: &Client,
    app_id: u64,
    interaction_token: &str,
    payload: Value,
) -> Option<(u64, u64)> {
    let url = format!("{DISCORD_API}/webhooks/{app_id}/{interaction_token}/messages/@original");
    let resp = http.patch(&url).json(&payload).send().await.ok()?;
    let val = resp.json::<Value>().await.ok()?;
    let ch_id = val.get("channel_id")?.as_str()?.parse::<u64>().ok()?;
    let msg_id = val.get("id")?.as_str()?.parse::<u64>().ok()?;
    Some((ch_id, msg_id))
}

fn ensure_voice_for_play(state: &AppState, guild_id: Option<u64>, user_id: Option<u64>) {
    if state.target().is_none() || state.is_paused() {
        if let (Some(gid), Some(uid)) = (guild_id, user_id) {
            if let Some(ch) = state.user_voice_channel(gid, uid) {
                state.send_cmd(BotCommand::SetTarget {
                    guild_id: gid,
                    channel_id: ch,
                });
                return;
            }
        }
        if state.target().is_some() && state.is_paused() {
            state.send_cmd(BotCommand::JoinOrReconnect);
        }
    }
}

pub async fn handle_interaction(http: Client, state: Arc<AppState>, interaction: Value) {
    let Some(id) = interaction.get("id").and_then(Value::as_str) else {
        return;
    };
    let Some(token) = interaction.get("token").and_then(Value::as_str) else {
        return;
    };
    let kind = interaction.get("type").and_then(Value::as_u64).unwrap_or(0);
    let guild_id = interaction
        .get("guild_id")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok());
    let user_id = interaction
        .pointer("/member/user/id")
        .or_else(|| interaction.pointer("/user/id"))
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok());
    let username = interaction
        .pointer("/member/user/username")
        .or_else(|| interaction.pointer("/user/username"))
        .and_then(Value::as_str)
        .unwrap_or("User")
        .to_string();

    match kind {
        // Application Commands
        2 => {
            let name = interaction
                .pointer("/data/name")
                .and_then(Value::as_str)
                .unwrap_or("");
            match name {
                "voice" => {
                    let payload = json!({
                        "type": 4,
                        "data": build_panel_message(&state)
                    });
                    if let Err(err) = send_interaction_callback(&http, id, token, payload).await {
                        state.log_err(format!("[Discord UI] {err}"));
                    }
                }
                "play" => {
                    let query = interaction
                        .pointer("/data/options/0/value")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_string();

                    // Defer reply immediately so YouTube search never hits 3s timeout
                    if let Err(err) =
                        send_interaction_callback(&http, id, token, json!({ "type": 5 })).await
                    {
                        state.log_err(format!("[Discord UI] {err}"));
                        return;
                    }

                    ensure_voice_for_play(&state, guild_id, user_id);
                    let app_id = state.application_id.read().ok().and_then(|g| *g).unwrap_or(0);

                    if state.target().is_none() {
                        edit_original_interaction(
                            &http,
                            app_id,
                            token,
                            json!({
                                "content": "Bot belum berada di voice channel. Masuk ke voice channel dulu lalu jalankan `/play`, atau pilih channel lewat `/voice`."
                            }),
                        )
                        .await;
                        return;
                    }

                    match music::resolve_input(&http, &state, &query, username, user_id).await {
                        Ok(music::ResolvedInput::Single(track)) => {
                            let title = track.title.clone();
                            let url = track.webpage_url.clone();
                            let dur = format_track_duration(track.duration_secs);
                            let was_playing = state.current_track().is_some();
                            let pos = state.queue_snapshot().len() + 1;

                            state.send_music(MusicCommand::Enqueue(track));

                            if was_playing {
                                edit_original_interaction(
                                    &http,
                                    app_id,
                                    token,
                                    json!({
                                        "embeds": [{
                                            "title": "➕ Ditambahkan ke Antrean",
                                            "color": 0x2ECC71u32,
                                            "description": format!("Antrean **#{pos}**:\n💿 [{title}]({url}) `({dur})`")
                                        }]
                                    }),
                                )
                                .await;
                            } else {
                                tokio::time::sleep(Duration::from_millis(200)).await;
                                if let Some((ch_id, msg_id)) = edit_original_interaction(
                                    &http,
                                    app_id,
                                    token,
                                    build_music_panel(&state),
                                )
                                .await
                                {
                                    state.set_music_panel_target(ch_id, msg_id);
                                }
                            }
                        }
                        Ok(music::ResolvedInput::Playlist { name, tracks }) => {
                            let count = tracks.len();
                            let was_playing = state.current_track().is_some();
                            for track in tracks {
                                state.send_music(MusicCommand::Enqueue(track));
                            }
                            if was_playing {
                                edit_original_interaction(
                                    &http,
                                    app_id,
                                    token,
                                    json!({
                                        "embeds": [{
                                            "title": "📀 Playlist / Album Spotify Ditambahkan",
                                            "color": 0x1DB954u32,
                                            "description": format!("**{name}** — **{count} lagu** dimasukkan ke antrean! Cek daftar dengan `/queue`.")
                                        }]
                                    }),
                                )
                                .await;
                            } else {
                                tokio::time::sleep(Duration::from_millis(250)).await;
                                if let Some((ch_id, msg_id)) = edit_original_interaction(
                                    &http,
                                    app_id,
                                    token,
                                    build_music_panel(&state),
                                )
                                .await
                                {
                                    state.set_music_panel_target(ch_id, msg_id);
                                }
                            }
                        }
                        Err(err) => {
                            edit_original_interaction(
                                &http,
                                app_id,
                                token,
                                json!({ "content": format!("❌ {err}") }),
                            )
                            .await;
                        }
                    }
                }
                "skip" => {
                    state.send_music(MusicCommand::Skip);
                    let _ = send_interaction_callback(
                        &http,
                        id,
                        token,
                        json!({
                            "type": 4,
                            "data": { "content": "⏭️ Lagu dilewati." }
                        }),
                    )
                    .await;
                }
                "stop" => {
                    state.send_music(MusicCommand::Stop);
                    let _ = send_interaction_callback(
                        &http,
                        id,
                        token,
                        json!({
                            "type": 4,
                            "data": { "content": "⏹️ Musik dihentikan dan antrean dikosongkan (bot tetap stay di voice)." }
                        }),
                    )
                    .await;
                }
                "queue" => {
                    let _ = send_interaction_callback(
                        &http,
                        id,
                        token,
                        json!({
                            "type": 4,
                            "data": build_queue_embed(&state)
                        }),
                    )
                    .await;
                }
                "status" => {
                    if !user_is_owner_or_admin(&state, &interaction) {
                        let _ = send_interaction_callback(
                            &http,
                            id,
                            token,
                            json!({
                                "type": 4,
                                "data": {
                                    "content": "🔒 Hanya Owner bot (`OWNER_ID`) / Administrator yang boleh mengubah status bot.",
                                    "flags": 64
                                }
                            }),
                        )
                        .await;
                        return;
                    }

                    let current = state.get_presence();
                    let mut new_text = current.activity_text;
                    let mut new_type = current.activity_type;
                    let mut new_online = current.online_status;

                    if let Some(opts) = interaction.pointer("/data/options").and_then(Value::as_array) {
                        for opt in opts {
                            let opt_name = opt.get("name").and_then(Value::as_str).unwrap_or("");
                            let opt_val = opt.get("value").and_then(Value::as_str).unwrap_or("");
                            match opt_name {
                                "text" => new_text = opt_val.trim().to_string(),
                                "type" => new_type = parse_activity_type(opt_val),
                                "online" if matches!(opt_val, "online" | "idle" | "dnd" | "invisible") => {
                                    new_online = opt_val.to_string();
                                }
                                _ => {}
                            }
                        }
                    }

                    let p = PresenceConfig {
                        online_status: new_online.clone(),
                        activity_type: new_type,
                        activity_text: new_text.clone(),
                    };
                    state.send_cmd(BotCommand::UpdatePresence(p));

                    let label = activity_type_label(new_type);
                    let _ = send_interaction_callback(
                        &http,
                        id,
                        token,
                        json!({
                            "type": 4,
                            "data": {
                                "content": format!("✅ Status bot diubah menjadi: **{label} `{new_text}`** (`{new_online}`)."),
                                "flags": 64
                            }
                        }),
                    )
                    .await;
                }
                _ => {}
            }
        }
        // Message Component (Buttons & Channel Select)
        3 => {
            let custom_id = interaction
                .pointer("/data/custom_id")
                .and_then(Value::as_str)
                .unwrap_or("");

            let is_music_btn = custom_id.starts_with("music:") || custom_id.starts_with("mp:");
            if !is_music_btn
                && custom_id != "voice:refresh"
                && !user_can_control_interaction(&state, &interaction)
            {
                let denied = json!({
                    "type": 4,
                    "data": {
                        "content": "Kamu perlu permission **Manage Channels / Move Members / Administrator** untuk mengatur voice bot ini.",
                        "flags": 64
                    }
                });
                let _ = send_interaction_callback(&http, id, token, denied).await;
                return;
            }

            // Dedicated Music Panel buttons (`mp:*`)
            if custom_id.starts_with("mp:") {
                if let (Some(ch), Some(mid)) = (
                    interaction
                        .get("channel_id")
                        .and_then(Value::as_str)
                        .and_then(|s| s.parse::<u64>().ok()),
                    interaction
                        .pointer("/message/id")
                        .and_then(Value::as_str)
                        .and_then(|s| s.parse::<u64>().ok()),
                ) {
                    state.set_music_panel_target(ch, mid);
                }

                if custom_id == "mp:queue" {
                    let mut data = build_queue_embed(&state);
                    data["flags"] = json!(64);
                    let _ = send_interaction_callback(
                        &http,
                        id,
                        token,
                        json!({ "type": 4, "data": data }),
                    )
                    .await;
                    return;
                }

                match custom_id {
                    "mp:back" => {
                        state.send_music(MusicCommand::Back);
                        tokio::time::sleep(Duration::from_millis(200)).await;
                    }
                    "mp:pause" => {
                        state.send_music(MusicCommand::TogglePause);
                        tokio::time::sleep(Duration::from_millis(120)).await;
                    }
                    "mp:skip" => {
                        state.send_music(MusicCommand::Skip);
                        tokio::time::sleep(Duration::from_millis(200)).await;
                    }
                    "mp:stop" => {
                        state.send_music(MusicCommand::Stop);
                        tokio::time::sleep(Duration::from_millis(150)).await;
                    }
                    "mp:shuffle" => {
                        state.send_music(MusicCommand::Shuffle);
                        tokio::time::sleep(Duration::from_millis(120)).await;
                    }
                    "mp:loop" => {
                        state.send_music(MusicCommand::CycleLoop);
                        tokio::time::sleep(Duration::from_millis(120)).await;
                    }
                    "mp:autoplay" => {
                        state.send_music(MusicCommand::ToggleAutoplay);
                        tokio::time::sleep(Duration::from_millis(120)).await;
                    }
                    "mp:refresh" => {}
                    _ => return,
                }

                let payload = json!({
                    "type": 7,
                    "data": build_music_panel(&state)
                });
                if let Err(err) = send_interaction_callback(&http, id, token, payload).await {
                    state.log_err(format!("[Discord UI] {err}"));
                }
                return;
            }

            match custom_id {
                "voice:join" => {
                    state.send_cmd(BotCommand::JoinOrReconnect);
                    tokio::time::sleep(Duration::from_millis(180)).await;
                }
                "voice:leave" => {
                    state.send_cmd(BotCommand::Leave);
                    tokio::time::sleep(Duration::from_millis(120)).await;
                }
                "voice:mute" => {
                    state.send_cmd(BotCommand::ToggleMute);
                    tokio::time::sleep(Duration::from_millis(120)).await;
                }
                "voice:deaf" => {
                    state.send_cmd(BotCommand::ToggleDeaf);
                    tokio::time::sleep(Duration::from_millis(120)).await;
                }
                "voice:channel" => {
                    let target_gid = guild_id.or_else(|| state.guild_id());
                    let channel_id = interaction
                        .pointer("/data/values/0")
                        .and_then(Value::as_str)
                        .and_then(|s| s.parse::<u64>().ok());

                    if let (Some(gid), Some(cid)) = (target_gid, channel_id) {
                        state.send_cmd(BotCommand::SetTarget {
                            guild_id: gid,
                            channel_id: cid,
                        });
                        tokio::time::sleep(Duration::from_millis(180)).await;
                    }
                }
                "music:pause" => {
                    state.send_music(MusicCommand::TogglePause);
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                "music:skip" => {
                    state.send_music(MusicCommand::Skip);
                    tokio::time::sleep(Duration::from_millis(150)).await;
                }
                "music:stop" => {
                    state.send_music(MusicCommand::Stop);
                    tokio::time::sleep(Duration::from_millis(150)).await;
                }
                "voice:refresh" => {}
                _ => return,
            }

            let payload = json!({
                "type": 7,
                "data": build_panel_message(&state)
            });
            if let Err(err) = send_interaction_callback(&http, id, token, payload).await {
                state.log_err(format!("[Discord UI] {err}"));
            }
        }
        _ => {}
    }
}

fn extract_channel_mention(text: &str) -> Option<u64> {
    let start = text.find("<#")? + 2;
    let rest = &text[start..];
    let end = rest.find('>')?;
    rest[..end].parse::<u64>().ok()
}

async fn send_channel_reply(
    http: &Client,
    state: &AppState,
    channel_id: &str,
    message_id: Option<&str>,
    mut payload: Value,
) -> Option<(u64, u64)> {
    if let (Some(mid), Some(obj)) = (message_id, payload.as_object_mut()) {
        obj.insert(
            "message_reference".to_string(),
            json!({
                "message_id": mid,
                "fail_if_not_exists": false
            }),
        );
        obj.insert(
            "allowed_mentions".to_string(),
            json!({ "replied_user": false }),
        );
    }

    let url = format!("{DISCORD_API}/channels/{channel_id}/messages");
    match http
        .post(&url)
        .header("Authorization", format!("Bot {}", state.config.token))
        .json(&payload)
        .send()
        .await
    {
        Ok(resp) if resp.status().is_success() => {
            let val = resp.json::<Value>().await.ok()?;
            let ch = val.get("channel_id")?.as_str()?.parse::<u64>().ok()?;
            let mid = val.get("id")?.as_str()?.parse::<u64>().ok()?;
            Some((ch, mid))
        }
        Ok(resp) => {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            state.log_err(format!(
                "[Discord UI] Failed to reply mention ({status}): {text}"
            ));
            None
        }
        Err(err) => {
            state.log_err(format!("[Discord UI] Error replying mention: {err}"));
            None
        }
    }
}

pub async fn handle_mention_message(http: Client, state: Arc<AppState>, msg: Value) {
    if msg.pointer("/author/bot").and_then(Value::as_bool) == Some(true) {
        return;
    }

    let Some(bot_id) = state.bot_id.read().ok().and_then(|g| *g) else {
        return;
    };
    let bot_id_str = bot_id.to_string();

    let mentioned_in_list = msg
        .get("mentions")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .any(|u| u.get("id").and_then(Value::as_str) == Some(bot_id_str.as_str()))
        })
        .unwrap_or(false);

    let content = msg.get("content").and_then(Value::as_str).unwrap_or("");
    let tag_plain = format!("<@{bot_id}>");
    let tag_nick = format!("<@!{bot_id}>");
    let mentioned_in_text = content.contains(&tag_plain) || content.contains(&tag_nick);

    if !mentioned_in_list && !mentioned_in_text {
        return;
    }

    if !mentioned_in_text
        && msg
            .get("referenced_message")
            .is_some_and(|v| !v.is_null())
    {
        return;
    }

    let Some(channel_id) = msg.get("channel_id").and_then(Value::as_str) else {
        return;
    };
    let Some(guild_id) = msg
        .get("guild_id")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok())
    else {
        return;
    };
    let message_id = msg.get("id").and_then(Value::as_str);
    let author_id = msg
        .pointer("/author/id")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok());
    let author_name = msg
        .pointer("/author/username")
        .and_then(Value::as_str)
        .unwrap_or("User")
        .to_string();

    let cleaned = content
        .replace(&tag_nick, "")
        .replace(&tag_plain, "")
        .trim()
        .to_string();
    let cleaned_lower = cleaned.to_ascii_lowercase();

    // Case 1: `@Bot play <query>` or `@Bot p <query>`
    if let Some(rest) = cleaned
        .strip_prefix("play ")
        .or_else(|| cleaned.strip_prefix("Play "))
        .or_else(|| cleaned.strip_prefix("PLAY "))
        .or_else(|| cleaned.strip_prefix("p "))
        .or_else(|| cleaned.strip_prefix("P "))
    {
        let query = rest.trim();
        ensure_voice_for_play(&state, Some(guild_id), author_id);
        if state.target().is_none() {
            send_channel_reply(
                &http,
                &state,
                channel_id,
                message_id,
                json!({ "content": "Masuk voice channel dulu atau tag `@Bot #nama-voice` sebelum memutar musik." }),
            )
            .await;
            return;
        }

        match music::resolve_input(&http, &state, query, author_name, author_id).await {
            Ok(music::ResolvedInput::Single(track)) => {
                let title = track.title.clone();
                let url = track.webpage_url.clone();
                let dur = format_track_duration(track.duration_secs);
                let was_playing = state.current_track().is_some();
                let pos = state.queue_snapshot().len() + 1;
                state.send_music(MusicCommand::Enqueue(track));

                if was_playing {
                    send_channel_reply(
                        &http,
                        &state,
                        channel_id,
                        message_id,
                        json!({
                            "embeds": [{
                                "title": "➕ Ditambahkan ke Antrean",
                                "color": 0x2ECC71u32,
                                "description": format!("Antrean **#{pos}**:\n💿 [{title}]({url}) `({dur})`")
                            }]
                        }),
                    )
                    .await;
                } else {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    if let Some((ch, mid)) = send_channel_reply(
                        &http,
                        &state,
                        channel_id,
                        message_id,
                        build_music_panel(&state),
                    )
                    .await
                    {
                        state.set_music_panel_target(ch, mid);
                    }
                }
            }
            Ok(music::ResolvedInput::Playlist { name, tracks }) => {
                let count = tracks.len();
                let was_playing = state.current_track().is_some();
                for track in tracks {
                    state.send_music(MusicCommand::Enqueue(track));
                }
                if was_playing {
                    send_channel_reply(
                        &http,
                        &state,
                        channel_id,
                        message_id,
                        json!({
                            "embeds": [{
                                "title": "📀 Playlist / Album Spotify Ditambahkan",
                                "color": 0x1DB954u32,
                                "description": format!("**{name}** — **{count} lagu** dimasukkan ke antrean! Cek daftar dengan `/queue`.")
                            }]
                        }),
                    )
                    .await;
                } else {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    if let Some((ch, mid)) = send_channel_reply(
                        &http,
                        &state,
                        channel_id,
                        message_id,
                        build_music_panel(&state),
                    )
                    .await
                    {
                        state.set_music_panel_target(ch, mid);
                    }
                }
            }
            Err(err) => {
                send_channel_reply(
                    &http,
                    &state,
                    channel_id,
                    message_id,
                    json!({ "content": format!("❌ {err}") }),
                )
                .await;
            }
        }
        return;
    }

    // Music shortcuts: skip / stop / queue / pause
    if cleaned_lower == "skip" || cleaned_lower == "s" {
        state.send_music(MusicCommand::Skip);
        send_channel_reply(
            &http,
            &state,
            channel_id,
            message_id,
            json!({ "content": "⏭️ Lagu dilewati." }),
        )
        .await;
        return;
    }
    if cleaned_lower == "stop" {
        state.send_music(MusicCommand::Stop);
        send_channel_reply(
            &http,
            &state,
            channel_id,
            message_id,
            json!({ "content": "⏹️ Musik dihentikan dan antrean dikosongkan." }),
        )
        .await;
        return;
    }
    if cleaned_lower == "pause" || cleaned_lower == "resume" {
        state.send_music(MusicCommand::TogglePause);
        send_channel_reply(
            &http,
            &state,
            channel_id,
            message_id,
            json!({ "content": "⏯️ Status pause/resume musik diubah." }),
        )
        .await;
        return;
    }
    if cleaned_lower == "queue" || cleaned_lower == "q" {
        send_channel_reply(
            &http,
            &state,
            channel_id,
            message_id,
            build_queue_embed(&state),
        )
        .await;
        return;
    }

    // Owner/Admin shortcut: `@Bot resetcmd` or `@Bot sync` -> clear global & reset+resync guild slash commands
    if matches!(
        cleaned_lower.as_str(),
        "resetcmd" | "reset" | "sync" | "synccmd" | "resync"
    ) {
        let is_owner = state
            .config
            .owner_id
            .map(|oid| author_id == Some(oid))
            .unwrap_or_else(|| user_can_control_message(&state, guild_id, &msg));

        if !is_owner {
            send_channel_reply(
                &http,
                &state,
                channel_id,
                message_id,
                json!({ "content": "🔒 Hanya Owner (`OWNER_ID`) / Admin yang boleh me-reset slash command." }),
            )
            .await;
            return;
        }

        match reset_and_resync_commands(&http, &state, Some(guild_id)).await {
            Ok(count) => {
                send_channel_reply(
                    &http,
                    &state,
                    channel_id,
                    message_id,
                    json!({
                        "content": format!("✅ Slash command berhasil di-reset & disinkronkan ulang ({count} server). Global command lama juga sudah dibersihkan agar tidak bentrok/ganda.")
                    }),
                )
                .await;
            }
            Err(err) => {
                send_channel_reply(
                    &http,
                    &state,
                    channel_id,
                    message_id,
                    json!({ "content": format!("❌ Gagal reset slash command: {err}") }),
                )
                .await;
            }
        }
        return;
    }

    // Case 2: User tagged a voice channel directly -> `@Bot #voice-channel`
    if let Some(mentioned_ch_id) = extract_channel_mention(&cleaned) {
        if !user_can_control_message(&state, guild_id, &msg) {
            let denied = json!({
                "content": "Kamu perlu permission **Manage Channels / Move Members / Administrator** untuk memindahkan bot."
            });
            send_channel_reply(&http, &state, channel_id, message_id, denied).await;
            return;
        }

        match verify_voice_channel(&http, &state, mentioned_ch_id).await {
            Some((ch_guild_id, kind)) if kind == 2 || kind == 13 => {
                state.send_cmd(BotCommand::SetTarget {
                    guild_id: ch_guild_id,
                    channel_id: mentioned_ch_id,
                });
                tokio::time::sleep(Duration::from_millis(220)).await;
                let payload = build_panel_message(&state);
                send_channel_reply(&http, &state, channel_id, message_id, payload).await;
                return;
            }
            Some(_) => {
                let err_msg = json!({
                    "content": format!("<#{mentioned_ch_id}> bukan Voice Channel! Tag voice channel pakai `#nama-voice` atau pilih dari dropdown `/voice`.")
                });
                send_channel_reply(&http, &state, channel_id, message_id, err_msg).await;
                return;
            }
            None => {
                let err_msg = json!({
                    "content": format!("Tidak bisa mengakses <#{mentioned_ch_id}>. Pastikan bot punya izin **View Channels** & **Connect**.")
                });
                send_channel_reply(&http, &state, channel_id, message_id, err_msg).await;
                return;
            }
        }
    }

    // Case 3: `@Bot join` -> join the voice channel the user is currently in
    if cleaned_lower == "join" {
        if !user_can_control_message(&state, guild_id, &msg) {
            let denied = json!({
                "content": "Kamu perlu permission **Manage Channels / Move Members / Administrator** untuk mengatur bot."
            });
            send_channel_reply(&http, &state, channel_id, message_id, denied).await;
            return;
        }

        if let Some(user_ch) = author_id.and_then(|uid| state.user_voice_channel(guild_id, uid)) {
            state.send_cmd(BotCommand::SetTarget {
                guild_id,
                channel_id: user_ch,
            });
            tokio::time::sleep(Duration::from_millis(220)).await;
            let payload = build_panel_message(&state);
            send_channel_reply(&http, &state, channel_id, message_id, payload).await;
        } else {
            let hint = json!({
                "content": format!("Kamu belum masuk ke voice channel. Masuk voice dulu lalu ketik `<@{bot_id}> join`, atau langsung tag `<@{bot_id}> #nama-voice`!")
            });
            send_channel_reply(&http, &state, channel_id, message_id, hint).await;
        }
        return;
    }

    // Case 4: `@Bot menu` / `panel` / `voice` / `ui` / `control`
    let payload = if matches!(
        cleaned_lower.as_str(),
        "menu" | "panel" | "voice" | "ui" | "control"
    ) {
        build_panel_message(&state)
    } else {
        // Case 5: Plain `@Bot` or `@Bot ping`
        let ping_text = state
            .ping_ms()
            .map(|ms| format!("{ms} ms"))
            .unwrap_or_else(|| "measuring...".to_string());
        let uptime = format_duration(state.uptime_secs());
        let voice_ch = state
            .channel_id()
            .map(|id| format!("<#{id}>"))
            .unwrap_or_else(|| "*Belum dipilih*".to_string());
        let status_short = match state.get_status() {
            VoiceStatus::Idle => "⚪ Standby".to_string(),
            VoiceStatus::Connected { dave_version, .. } => {
                format!("🟢 Connected (DAVE v{dave_version})")
            }
            VoiceStatus::Connecting => "🟡 Connecting...".to_string(),
            VoiceStatus::Paused => "⏸️ Paused".to_string(),
            VoiceStatus::Disconnected { .. } => "🔴 Reconnecting...".to_string(),
        };

        let title = if cleaned_lower == "ping" {
            format!("🏓 Pong! `{ping_text}`")
        } else {
            format!("👋 Halo! Ping: `{ping_text}`")
        };

        json!({
            "embeds": [
                {
                    "title": title,
                    "color": 0x5865F2u32,
                    "description": format!(
                        "**Status:** {status_short}\n**Channel:** {voice_ch}\n**Uptime:** `{uptime}`\n\n• **`/voice`** atau **`<@{bot_id}> menu`** — buka panel kontrol\n• **`/play <judul/link>`** atau **`<@{bot_id}> play <judul>`** — putar musik YouTube\n• **`<@{bot_id}> #nama-voice`** / **`<@{bot_id}> join`** — pindah voice channel"
                    )
                }
            ],
            "components": [
                {
                    "type": 1,
                    "components": [
                        {
                            "type": 2,
                            "style": 1,
                            "label": "🎛️ Buka Menu Kontrol",
                            "custom_id": "voice:refresh"
                        }
                    ]
                }
            ]
        })
    };

    send_channel_reply(&http, &state, channel_id, message_id, payload).await;
}
