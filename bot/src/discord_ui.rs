use std::{sync::Arc, time::Duration};

use reqwest::Client;
use serde_json::{json, Value};

use crate::state::{format_duration, AppState, BotCommand, VoiceChannelEntry, VoiceStatus};

const DISCORD_API: &str = "https://discord.com/api/v10";

// ADMINISTRATOR (1<<3) | MANAGE_CHANNELS (1<<4) | MANAGE_GUILD (1<<5) | MOVE_MEMBERS (1<<24)
const ALLOWED_PERMS_MASK: u64 = (1 << 3) | (1 << 4) | (1 << 5) | (1 << 24);

pub fn build_http_client() -> Client {
    Client::builder()
        .timeout(Duration::from_secs(12))
        .user_agent("kei-archive-bot/1.0")
        .build()
        .expect("Failed to create HTTP client")
}

pub async fn register_guild_commands(http: &Client, state: &Arc<AppState>, app_id: u64) {
    let url = format!(
        "{DISCORD_API}/applications/{app_id}/guilds/{}/commands",
        state.config.guild_id
    );
    let body = json!([
        {
            "name": "voice",
            "description": "Buka menu kontrol Always-On Voice Bot",
            "type": 1
        }
    ]);

    match http
        .put(&url)
        .header("Authorization", format!("Bot {}", state.config.token))
        .json(&body)
        .send()
        .await
    {
        Ok(resp) if resp.status().is_success() => {
            state.log("[Discord UI] Slash command /voice registered on guild.");
        }
        Ok(resp) => {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            state.log_err(format!(
                "[Discord UI] Failed to register /voice ({status}): {text} (pastikan bot di-invite dengan scope applications.commands)"
            ));
        }
        Err(err) => {
            state.log_err(format!("[Discord UI] Error registering /voice: {err}"));
        }
    }
}

pub async fn refresh_guild_voice_channels(http: &Client, state: &Arc<AppState>) {
    let url = format!("{DISCORD_API}/guilds/{}/channels", state.config.guild_id);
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

    let mut channels: Vec<(i64, VoiceChannelEntry)> = items
        .into_iter()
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
            Some((pos, VoiceChannelEntry { id, name, kind }))
        })
        .collect();

    channels.sort_by_key(|(pos, _)| *pos);
    let list: Vec<VoiceChannelEntry> = channels.into_iter().map(|(_, c)| c).collect();

    if let Ok(mut guard) = state.voice_channels.write() {
        *guard = list;
    }
}

pub fn build_panel_message(state: &AppState) -> Value {
    let channel_id = state.channel_id();
    let muted = state.is_muted();
    let deafened = state.is_deafened();
    let paused = state.is_paused();
    let uptime = format_duration(state.uptime_secs());
    let ping_str = state
        .ping_ms()
        .map(|ms| format!("`{ms} ms`"))
        .unwrap_or_else(|| "`...`".to_string());

    let (status_label, color, detail) = match state.get_status() {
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

    let audio_label = format!(
        "{} • {}",
        if muted { "🔇 Muted" } else { "🎙️ Unmuted" },
        if deafened { "🎧 Deafened" } else { "🔊 Undeafened" }
    );

    let join_label = if paused { "▶️ Join" } else { "🔄 Reconnect" };
    let join_style = if paused { 3 } else { 1 }; // 3 = Success, 1 = Primary

    json!({
        "embeds": [
            {
                "title": "🎧 Always-On Voice Control Panel",
                "color": color,
                "fields": [
                    {
                        "name": "Status",
                        "value": status_label,
                        "inline": true
                    },
                    {
                        "name": "Voice Channel",
                        "value": format!("<#{channel_id}>"),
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
                        "name": "Detail",
                        "value": detail,
                        "inline": false
                    }
                ],
                "footer": {
                    "text": "Gunakan tombol atau dropdown di bawah untuk mengatur bot"
                }
            }
        ],
        "components": [
            {
                "type": 1,
                "components": [
                    {
                        "type": 2,
                        "style": join_style,
                        "label": join_label,
                        "custom_id": "voice:join"
                    },
                    {
                        "type": 2,
                        "style": 4,
                        "label": "⏹️ Leave",
                        "custom_id": "voice:leave",
                        "disabled": paused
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
            },
            {
                "type": 1,
                "components": [
                    {
                        "type": 8,
                        "custom_id": "voice:channel",
                        "placeholder": "Pindah ke voice channel lain...",
                        "channel_types": [2, 13],
                        "min_values": 1,
                        "max_values": 1
                    }
                ]
            }
        ]
    })
}

fn user_can_control(state: &AppState, interaction: &Value) -> bool {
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

pub async fn handle_interaction(http: Client, state: Arc<AppState>, interaction: Value) {
    let Some(id) = interaction.get("id").and_then(Value::as_str) else {
        return;
    };
    let Some(token) = interaction.get("token").and_then(Value::as_str) else {
        return;
    };
    let kind = interaction.get("type").and_then(Value::as_u64).unwrap_or(0);

    match kind {
        // Application Command (/voice)
        2 => {
            let name = interaction
                .pointer("/data/name")
                .and_then(Value::as_str)
                .unwrap_or("");
            if name != "voice" {
                return;
            }
            let payload = json!({
                "type": 4,
                "data": build_panel_message(&state)
            });
            if let Err(err) = send_interaction_callback(&http, id, token, payload).await {
                state.log_err(format!("[Discord UI] {err}"));
            }
        }
        // Message Component (Buttons & Channel Select)
        3 => {
            let custom_id = interaction
                .pointer("/data/custom_id")
                .and_then(Value::as_str)
                .unwrap_or("");

            if custom_id != "voice:refresh" && !user_can_control(&state, &interaction) {
                let denied = json!({
                    "type": 4,
                    "data": {
                        "content": "Kamu perlu permission **Manage Channels / Move Members / Administrator** untuk mengatur bot ini.",
                        "flags": 64
                    }
                });
                let _ = send_interaction_callback(&http, id, token, denied).await;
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
                    if let Some(ch_str) = interaction
                        .pointer("/data/values/0")
                        .and_then(Value::as_str)
                    {
                        if let Ok(ch_id) = ch_str.parse::<u64>() {
                            state.send_cmd(BotCommand::SetChannel(ch_id));
                            tokio::time::sleep(Duration::from_millis(180)).await;
                        }
                    }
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

    // Ignore replies that auto-ping the bot unless the user actually wrote a tag in the text
    if !mentioned_in_text && msg.get("referenced_message").is_some_and(|v| !v.is_null()) {
        return;
    }

    let Some(channel_id) = msg.get("channel_id").and_then(Value::as_str) else {
        return;
    };
    let message_id = msg.get("id").and_then(Value::as_str);

    let cleaned = content
        .replace(&tag_nick, "")
        .replace(&tag_plain, "")
        .trim()
        .to_ascii_lowercase();

    let mut payload = if matches!(cleaned.as_str(), "menu" | "panel" | "voice" | "ui" | "control") {
        build_panel_message(&state)
    } else {
        let ping_text = state
            .ping_ms()
            .map(|ms| format!("{ms} ms"))
            .unwrap_or_else(|| "measuring...".to_string());
        let uptime = format_duration(state.uptime_secs());
        let voice_ch = state.channel_id();
        let status_short = match state.get_status() {
            VoiceStatus::Connected { dave_version, .. } => {
                format!("🟢 Connected (DAVE v{dave_version})")
            }
            VoiceStatus::Connecting => "🟡 Connecting...".to_string(),
            VoiceStatus::Paused => "⏸️ Paused".to_string(),
            VoiceStatus::Disconnected { .. } => "🔴 Reconnecting...".to_string(),
        };

        let title = if cleaned == "ping" {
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
                        "**Status:** {status_short}\n**Channel:** <#{voice_ch}>\n**Uptime:** `{uptime}`\n\nKetik **`/voice`** atau tag **`<@{bot_id}> menu`** (atau klik tombol di bawah) untuk membuka menu kontrol."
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

    if let (Some(mid), Some(obj)) = (message_id, payload.as_object_mut()) {
        obj.insert(
            "message_reference".to_string(),
            json!({
                "message_id": mid,
                "fail_if_not_exists": false
            }),
        );
        obj.insert("allowed_mentions".to_string(), json!({ "replied_user": false }));
    }

    let url = format!("{DISCORD_API}/channels/{channel_id}/messages");
    match http
        .post(&url)
        .header("Authorization", format!("Bot {}", state.config.token))
        .json(&payload)
        .send()
        .await
    {
        Ok(resp) if resp.status().is_success() => {}
        Ok(resp) => {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            state.log_err(format!("[Discord UI] Failed to reply mention ({status}): {text}"));
        }
        Err(err) => {
            state.log_err(format!("[Discord UI] Error replying mention: {err}"));
        }
    }
}
