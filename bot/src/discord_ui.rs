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

pub async fn register_guild_commands(
    http: &Client,
    state: &Arc<AppState>,
    app_id: u64,
    guild_id: u64,
) {
    let url = format!("{DISCORD_API}/applications/{app_id}/guilds/{guild_id}/commands");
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
            state.log(format!(
                "[Discord UI] Slash command /voice registered on guild {guild_id}."
            ));
        }
        Ok(resp) => {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            state.log_err(format!(
                "[Discord UI] Failed to register /voice on {guild_id} ({status}): {text}"
            ));
        }
        Err(err) => {
            state.log_err(format!("[Discord UI] Error registering /voice: {err}"));
        }
    }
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

async fn verify_voice_channel(http: &Client, state: &AppState, channel_id: u64) -> Option<(u64, u8)> {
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
    let gid = val.get("guild_id").and_then(Value::as_str)?.parse::<u64>().ok()?;
    Some((gid, kind))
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

    let join_label = if paused || !has_target {
        "▶️ Join"
    } else {
        "🔄 Reconnect"
    };
    let join_style = if paused || !has_target { 3 } else { 1 };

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
                        "name": "Detail",
                        "value": detail,
                        "inline": false
                    }
                ],
                "footer": {
                    "text": "Tips: bisa juga langsung tag @Bot #nama-voice atau @Bot join"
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
            },
            {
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
            }
        ]
    })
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

            if custom_id != "voice:refresh" && !user_can_control_interaction(&state, &interaction) {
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
                    let guild_id = interaction
                        .get("guild_id")
                        .and_then(Value::as_str)
                        .and_then(|s| s.parse::<u64>().ok())
                        .or_else(|| state.guild_id());
                    let channel_id = interaction
                        .pointer("/data/values/0")
                        .and_then(Value::as_str)
                        .and_then(|s| s.parse::<u64>().ok());

                    if let (Some(gid), Some(cid)) = (guild_id, channel_id) {
                        state.send_cmd(BotCommand::SetTarget {
                            guild_id: gid,
                            channel_id: cid,
                        });
                        tokio::time::sleep(Duration::from_millis(180)).await;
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
) {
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
        Ok(resp) if resp.status().is_success() => {}
        Ok(resp) => {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            state.log_err(format!(
                "[Discord UI] Failed to reply mention ({status}): {text}"
            ));
        }
        Err(err) => {
            state.log_err(format!("[Discord UI] Error replying mention: {err}"));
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

    let cleaned = content
        .replace(&tag_nick, "")
        .replace(&tag_plain, "")
        .trim()
        .to_string();
    let cleaned_lower = cleaned.to_ascii_lowercase();

    // Case 1: User tagged a voice channel directly -> `@Bot #voice-channel`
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

    // Case 2: `@Bot join` -> join the voice channel the user is currently in!
    if cleaned_lower == "join" {
        if !user_can_control_message(&state, guild_id, &msg) {
            let denied = json!({
                "content": "Kamu perlu permission **Manage Channels / Move Members / Administrator** untuk mengatur bot."
            });
            send_channel_reply(&http, &state, channel_id, message_id, denied).await;
            return;
        }

        let author_id = msg
            .pointer("/author/id")
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<u64>().ok());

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

    // Case 3: `@Bot menu` / `panel` / `voice` / `ui` / `control`
    let payload = if matches!(
        cleaned_lower.as_str(),
        "menu" | "panel" | "voice" | "ui" | "control"
    ) {
        build_panel_message(&state)
    } else {
        // Case 4: Plain `@Bot` or `@Bot ping`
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
                        "**Status:** {status_short}\n**Channel:** {voice_ch}\n**Uptime:** `{uptime}`\n\n• Ketik **`/voice`** atau **`<@{bot_id}> menu`** untuk buka menu\n• Tag **`<@{bot_id}> #nama-voice`** untuk langsung join voice channel\n• Ketik **`<@{bot_id}> join`** untuk ikut ke voice channel kamu"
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
