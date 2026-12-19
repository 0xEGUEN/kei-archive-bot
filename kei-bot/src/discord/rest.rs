use std::{
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use reqwest::{multipart, Client};
use serde_json::{json, Value};

use crate::state::{AppState, BotCommand, TextChannelEntry, VoiceChannelEntry};

pub const DISCORD_API: &str = "https://discord.com/api/v10";

// ADMINISTRATOR (1<<3) | MANAGE_CHANNELS (1<<4) | MANAGE_GUILD (1<<5) | MOVE_MEMBERS (1<<24)
pub const ALLOWED_PERMS_MASK: u64 = (1 << 3) | (1 << 4) | (1 << 5) | (1 << 24);
pub const PERM_MANAGE_MESSAGES: u64 = 1 << 13;
const DISCORD_EPOCH_MS: u64 = 1_420_070_400_000;
const BULK_DELETE_MAX_AGE_MS: u64 = 14 * 24 * 60 * 60 * 1000 - 60_000;

pub fn build_http_client() -> Client {
    Client::builder()
        .timeout(Duration::from_secs(20))
        .user_agent("kei-archive-bot/1.0")
        .build()
        .expect("Failed to create HTTP client")
}

pub async fn fetch_application_owners(http: &Client, state: &Arc<AppState>) {
    let url = format!("{DISCORD_API}/oauth2/applications/@me");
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

    let Ok(val) = resp.json::<Value>().await else {
        return;
    };

    let mut ids = Vec::new();
    if let Some(id) = val
        .pointer("/owner/id")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok())
    {
        ids.push(id);
    }
    if let Some(id) = val
        .pointer("/team/owner_user_id")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok())
    {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    if let Some(members) = val.pointer("/team/members").and_then(Value::as_array) {
        for m in members {
            let accepted = m
                .get("membership_state")
                .and_then(Value::as_u64)
                .map(|s| s == 2)
                .unwrap_or(false);
            let role_ok = m
                .get("role")
                .and_then(Value::as_str)
                .map(|r| matches!(r, "admin" | "developer"))
                .unwrap_or(true);
            if !accepted || !role_ok {
                continue;
            }
            if let Some(id) = m
                .pointer("/user/id")
                .and_then(Value::as_str)
                .and_then(|s| s.parse::<u64>().ok())
            {
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
        }
    }

    if !ids.is_empty() {
        if let Ok(mut guard) = state.app_owner_ids.write() {
            *guard = ids;
        }
    }
}

pub fn user_is_owner_or_admin(state: &AppState, interaction: &Value) -> bool {
    let uid = interaction
        .pointer("/member/user/id")
        .or_else(|| interaction.pointer("/user/id"))
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok());

    if state.is_bot_owner(uid) {
        return true;
    }

    if state.has_known_bot_owners() {
        return false;
    }

    interaction
        .pointer("/member/permissions")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok())
        .map(|p| (p & (1 << 3)) != 0)
        .unwrap_or(false)
}

pub fn user_can_control_interaction(state: &AppState, interaction: &Value) -> bool {
    if state.is_public_controls() {
        return true;
    }
    let uid = interaction
        .pointer("/member/user/id")
        .or_else(|| interaction.pointer("/user/id"))
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok());
    if state.is_bot_owner(uid) {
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

pub fn user_can_control_message(state: &AppState, guild_id: u64, msg: &Value) -> bool {
    if state.is_public_controls() {
        return true;
    }
    let author_id = msg
        .pointer("/author/id")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok());

    if state.is_bot_owner(author_id) {
        return true;
    }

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

pub fn user_can_manage_messages(state: &AppState, guild_id: u64, msg: &Value) -> bool {
    let author_id = msg
        .pointer("/author/id")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok());

    if state.is_bot_owner(author_id) {
        return true;
    }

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

    (effective_perms & ((1 << 3) | PERM_MANAGE_MESSAGES)) != 0
}

pub fn user_can_manage_messages_interaction(
    state: &AppState,
    guild_id: Option<u64>,
    interaction: &Value,
) -> bool {
    let uid = interaction
        .pointer("/member/user/id")
        .or_else(|| interaction.pointer("/user/id"))
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok());

    if state.is_bot_owner(uid) {
        return true;
    }

    if let (Some(gid), Some(u), Ok(owners)) = (guild_id, uid, state.guild_owners.read()) {
        if owners.get(&gid).copied() == Some(u) {
            return true;
        }
    }

    interaction
        .pointer("/member/permissions")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok())
        .map(|p| (p & ((1 << 3) | PERM_MANAGE_MESSAGES)) != 0)
        .unwrap_or(false)
}

pub async fn fetch_recent_messages(
    http: &Client,
    state: &AppState,
    channel_id: u64,
    limit: u8,
    before: Option<u64>,
) -> Result<Vec<Value>, String> {
    let clamped = limit.clamp(1, 100);
    let mut url = format!("{DISCORD_API}/channels/{channel_id}/messages?limit={clamped}");
    if let Some(b) = before {
        url.push_str(&format!("&before={b}"));
    }

    let resp = http
        .get(&url)
        .header("Authorization", format!("Bot {}", state.config.token))
        .send()
        .await
        .map_err(|e| format!("Gagal mengambil riwayat pesan: {e}"))?;

    let status = resp.status();
    if status.is_success() {
        resp.json::<Vec<Value>>()
            .await
            .map_err(|e| format!("Respons daftar pesan tidak valid: {e}"))
    } else if status.as_u16() == 403 {
        Err("🔒 Bot tidak punya izin **Read Message History** di channel ini.".to_string())
    } else {
        let body = resp.text().await.unwrap_or_default();
        Err(format!("❌ Gagal mengambil pesan ({status}): {body}"))
    }
}

pub async fn delete_discord_message(
    http: &Client,
    state: &AppState,
    channel_id: u64,
    message_id: u64,
) -> Result<(), String> {
    let url = format!("{DISCORD_API}/channels/{channel_id}/messages/{message_id}");
    for attempt in 0..2 {
        let resp = http
            .delete(&url)
            .header("Authorization", format!("Bot {}", state.config.token))
            .send()
            .await
            .map_err(|e| format!("Gagal menghapus pesan: {e}"))?;

        let status = resp.status();
        if status.is_success() {
            return Ok(());
        }
        if status.as_u16() == 429 && attempt == 0 {
            let wait_secs = resp
                .json::<Value>()
                .await
                .ok()
                .and_then(|v| v.get("retry_after").and_then(Value::as_f64))
                .unwrap_or(1.0)
                .clamp(0.2, 5.0);
            tokio::time::sleep(Duration::from_secs_f64(wait_secs + 0.1)).await;
            continue;
        }
        return match status.as_u16() {
            403 => Err(
                "🔒 Bot tidak punya izin **Manage Messages** untuk menghapus pesan tersebut."
                    .to_string(),
            ),
            404 => Err("⚪ Pesan tersebut sudah terhapus atau tidak ditemukan.".to_string()),
            _ => {
                let body = resp.text().await.unwrap_or_default();
                Err(format!("❌ Gagal menghapus pesan ({status}): {body}"))
            }
        };
    }
    Err("⏱️ Terkena rate limit saat menghapus pesan, coba lagi sebentar.".to_string())
}

pub fn is_within_bulk_delete_window(message_id: u64) -> bool {
    let created_ms = (message_id >> 22).saturating_add(DISCORD_EPOCH_MS);
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    now_ms.saturating_sub(created_ms) < BULK_DELETE_MAX_AGE_MS
}

pub async fn bulk_delete_messages(
    http: &Client,
    state: &AppState,
    channel_id: u64,
    message_ids: &[u64],
) -> Result<(usize, usize), String> {
    let fresh: Vec<u64> = message_ids
        .iter()
        .copied()
        .filter(|&id| is_within_bulk_delete_window(id))
        .take(100)
        .collect();
    let skipped_old = message_ids.len().saturating_sub(fresh.len());

    if fresh.is_empty() {
        return Ok((0, skipped_old));
    }
    if fresh.len() == 1 {
        delete_discord_message(http, state, channel_id, fresh[0]).await?;
        return Ok((1, skipped_old));
    }

    let url = format!("{DISCORD_API}/channels/{channel_id}/messages/bulk-delete");
    let id_strings: Vec<String> = fresh.iter().map(u64::to_string).collect();
    let resp = http
        .post(&url)
        .header("Authorization", format!("Bot {}", state.config.token))
        .json(&json!({ "messages": id_strings }))
        .send()
        .await
        .map_err(|e| format!("Gagal menghapus banyak pesan: {e}"))?;

    let status = resp.status();
    if status.is_success() {
        Ok((fresh.len(), skipped_old))
    } else if status.as_u16() == 403 {
        Err("🔒 Bot tidak punya izin **Manage Messages** di channel ini.".to_string())
    } else {
        let body = resp.text().await.unwrap_or_default();
        Err(format!("❌ Gagal bulk-delete pesan ({status}): {body}"))
    }
}

fn index_messages_profiles(state: &AppState, guild_id: Option<u64>, channel_id: u64, msgs: &[Value]) {
    let bot_id = state.bot_id.read().ok().and_then(|g| *g);
    for m in msgs {
        if let Some(author) = m.get("author") {
            crate::discord::guild_cache::cache_user_profile(
                state,
                guild_id,
                channel_id,
                author,
                m.get("member"),
                bot_id,
            );
        }
        if let Some(mentions) = m.get("mentions").and_then(Value::as_array) {
            for u in mentions {
                crate::discord::guild_cache::cache_user_profile(
                    state,
                    guild_id,
                    channel_id,
                    u,
                    u.get("member"),
                    bot_id,
                );
            }
        }
    }
}

pub async fn scan_guild_members_startup(
    http: &Client,
    state: &Arc<AppState>,
    guild_id: u64,
    active_text_channels: Vec<u64>,
) {
    let bot_id = state.bot_id.read().ok().and_then(|g| *g);
    let url = format!("{DISCORD_API}/guilds/{guild_id}/members?limit=1000");
    if let Ok(resp) = http
        .get(&url)
        .header("Authorization", format!("Bot {}", state.config.token))
        .send()
        .await
    {
        if resp.status().is_success() {
            if let Ok(members) = resp.json::<Vec<Value>>().await {
                let count = members.len();
                for member in members {
                    if let Some(user) = member.get("user") {
                        crate::discord::guild_cache::cache_user_profile(
                            state,
                            Some(guild_id),
                            0,
                            user,
                            Some(&member),
                            bot_id,
                        );
                    }
                }
                state.log(format!(
                    "[Discord] Scanned {count} member profiles on guild {guild_id}."
                ));
                return;
            }
        } else if resp.status().as_u16() == 403 {
            if let Ok(mut blocked) = state.guild_member_search_blocked.write() {
                blocked.insert(guild_id);
            }
            state.log(format!(
                "[Discord] Server Members Intent belum aktif di Developer Portal (guild {guild_id}) — scan otomatis via chat & voice."
            ));
        }
    }

    let mut scanned = 0usize;
    for ch_id in active_text_channels.into_iter().take(5) {
        if let Ok(mut s) = state.scanned_ai_channels.write() {
            s.insert(ch_id);
        }
        if let Ok(msgs) = fetch_recent_messages(http, state, ch_id, 100, None).await {
            index_messages_profiles(state, Some(guild_id), ch_id, &msgs);
            scanned += 1;
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
    if scanned > 0 {
        let total = state
            .guild_members
            .read()
            .ok()
            .and_then(|m| m.get(&guild_id).map(|g| g.len()))
            .unwrap_or(0);
        state.log(format!(
            "[Discord] Indexed {total} active member profiles from {scanned} channel(s) in guild {guild_id}."
        ));
    }
}

pub async fn ensure_channel_scanned_and_search_members(
    http: &Client,
    state: &AppState,
    guild_id: Option<u64>,
    channel_id: u64,
    prompt: &str,
) {
    if channel_id != 0 && guild_id.is_some() {
        let should_scan = state
            .scanned_ai_channels
            .write()
            .map(|mut s| s.insert(channel_id))
            .unwrap_or(false);
        if should_scan {
            if let Ok(msgs) = fetch_recent_messages(http, state, channel_id, 100, None).await {
                index_messages_profiles(state, guild_id, channel_id, &msgs);
            }
        }
    }

    let Some(gid) = guild_id else {
        return;
    };
    let is_blocked = state
        .guild_member_search_blocked
        .read()
        .map(|b| b.contains(&gid))
        .unwrap_or(false);
    if is_blocked {
        return;
    }

    let bot_id = state.bot_id.read().ok().and_then(|g| *g);
    let tokens = crate::state::extract_member_query_tokens(prompt);
    let mut searches = 0usize;
    for tok in tokens {
        if tok.chars().count() < 3 {
            continue;
        }
        if !state.find_matching_guild_members(gid, &tok, 1).is_empty() {
            continue;
        }
        searches += 1;
        if searches > 2 {
            break;
        }
        let url = format!("{DISCORD_API}/guilds/{gid}/members/search");
        let Ok(resp) = http
            .get(&url)
            .query(&[("query", tok.as_str()), ("limit", "5")])
            .header("Authorization", format!("Bot {}", state.config.token))
            .send()
            .await
        else {
            continue;
        };
        if resp.status().as_u16() == 403 {
            if let Ok(mut b) = state.guild_member_search_blocked.write() {
                b.insert(gid);
            }
            break;
        }
        if resp.status().is_success() {
            if let Ok(members) = resp.json::<Vec<Value>>().await {
                for member in members {
                    if let Some(user) = member.get("user") {
                        crate::discord::guild_cache::cache_user_profile(
                            state,
                            Some(gid),
                            channel_id,
                            user,
                            Some(&member),
                            bot_id,
                        );
                    }
                }
            }
        }
    }
}

pub async fn update_bot_avatar(
    http: &Client,
    state: &AppState,
    avatar_data_uri: Option<&str>,
) -> Result<Option<String>, String> {
    let url = format!("{DISCORD_API}/users/@me");
    let body = match avatar_data_uri {
        Some(uri) => json!({ "avatar": uri }),
        None => json!({ "avatar": Value::Null }),
    };

    let resp = http
        .patch(&url)
        .header("Authorization", format!("Bot {}", state.config.token))
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("❌ Gagal menghubungi Discord API: {e}"))?;

    let status = resp.status();
    if !status.is_success() {
        let raw_body = resp.text().await.unwrap_or_default();
        if status.as_u16() == 429 {
            let retry_after = serde_json::from_str::<Value>(&raw_body)
                .ok()
                .and_then(|v| v.get("retry_after").and_then(Value::as_f64))
                .unwrap_or(60.0);
            return Err(format!(
                "⏱️ Discord membatasi penggantian foto profil terlalu sering. Coba lagi dalam **{} detik**.",
                retry_after.ceil() as u64
            ));
        }
        let msg = serde_json::from_str::<Value>(&raw_body)
            .ok()
            .and_then(|v| v.get("message").and_then(Value::as_str).map(String::from))
            .unwrap_or(raw_body);
        return Err(format!("❌ Discord menolak perubahan avatar ({status}): {msg}"));
    }

    let val = resp
        .json::<Value>()
        .await
        .map_err(|e| format!("❌ Respons Discord tidak valid: {e}"))?;
    let uid = val.get("id").and_then(Value::as_str).unwrap_or("0");
    let new_url = val.get("avatar").and_then(Value::as_str).map(|av| {
        let ext = if av.starts_with("a_") { "gif" } else { "png" };
        format!("https://cdn.discordapp.com/avatars/{uid}/{av}.{ext}?size=256")
    });
    if let Ok(mut guard) = state.bot_avatar_url.write() {
        *guard = new_url.clone();
    }
    Ok(new_url)
}

/// Ensures the bot has (or is connecting to) a voice channel for playback.
/// Returns `true` if a target already exists or a join/target command was dispatched.
pub fn ensure_voice_for_play(state: &AppState, guild_id: Option<u64>, user_id: Option<u64>) -> bool {
    let same_guild = match guild_id {
        Some(gid) => state.guild_id() == Some(gid),
        None => state.target().is_some(),
    };
    if state.target().is_none() || state.is_paused() || !same_guild {
        if let (Some(gid), Some(uid)) = (guild_id, user_id) {
            if let Some(ch) = state.user_voice_channel(gid, uid) {
                state.send_cmd(BotCommand::SetTarget {
                    guild_id: gid,
                    channel_id: ch,
                });
                return true;
            }
        }
        if same_guild && state.target().is_some() && state.is_paused() {
            state.send_cmd(BotCommand::JoinOrReconnect);
            return true;
        }
        if !same_guild {
            return false;
        }
    }
    state.target().is_some()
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
    store_text_channels_from_slice(state, guild_id, &items);
}

pub fn store_text_channels_from_slice(state: &AppState, guild_id: u64, items: &[Value]) {
    let mut channels: Vec<(i64, TextChannelEntry)> = items
        .iter()
        .filter_map(|item| {
            let kind = item.get("type").and_then(Value::as_u64)? as u8;
            if kind != 0 && kind != 5 {
                return None;
            }
            let id = item.get("id").and_then(Value::as_str)?.parse::<u64>().ok()?;
            let name = item
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("channel")
                .to_string();
            let pos = item.get("position").and_then(Value::as_i64).unwrap_or(0);
            Some((
                pos,
                TextChannelEntry {
                    guild_id,
                    id,
                    name,
                },
            ))
        })
        .collect();

    channels.sort_by_key(|(pos, _)| *pos);
    let list: Vec<TextChannelEntry> = channels.into_iter().map(|(_, c)| c).collect();

    if let Ok(mut guard) = state.text_channels.write() {
        guard.insert(guild_id, list);
    }
}

pub async fn fetch_channel_guild_id(
    http: &Client,
    state: &AppState,
    channel_id: u64,
) -> Option<u64> {
    if let Some(gid) = state.find_text_channel_guild(channel_id) {
        return Some(gid);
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
    val.get("guild_id")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok())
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

pub async fn verify_voice_channel(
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

pub async fn send_interaction_callback(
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

pub async fn edit_original_interaction(
    http: &Client,
    app_id: u64,
    interaction_token: &str,
    payload: Value,
) -> Option<(u64, u64)> {
    let url = format!("{DISCORD_API}/webhooks/{app_id}/{interaction_token}/messages/@original");
    let resp = match http.patch(&url).json(&payload).send().await {
        Ok(r) => r,
        Err(err) => {
            eprintln!("[Discord UI] edit_original_interaction request error: {err}");
            return None;
        }
    };
    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        eprintln!("[Discord UI] edit_original_interaction failed ({status}): {body}");
        return None;
    }
    let val = resp.json::<Value>().await.ok()?;
    let ch_id = val.get("channel_id")?.as_str()?.parse::<u64>().ok()?;
    let msg_id = val.get("id")?.as_str()?.parse::<u64>().ok()?;
    Some((ch_id, msg_id))
}

/// Sends a POST webhook followup message. For a deferred interaction (type 5),
/// POST resolves the "thinking..." state into a new message so user mentions
/// fire real push/sound notifications (unlike PATCH edits which Discord suppresses).
pub async fn send_interaction_followup(
    http: &Client,
    app_id: u64,
    interaction_token: &str,
    payload: Value,
) -> Option<(u64, u64)> {
    let url = format!("{DISCORD_API}/webhooks/{app_id}/{interaction_token}?wait=true");
    let resp = match http.post(&url).json(&payload).send().await {
        Ok(r) => r,
        Err(err) => {
            eprintln!("[Discord UI] send_interaction_followup request error: {err}");
            return None;
        }
    };
    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        eprintln!("[Discord UI] send_interaction_followup failed ({status}): {body}");
        return None;
    }
    let val = resp.json::<Value>().await.ok()?;
    let ch_id = val.get("channel_id")?.as_str()?.parse::<u64>().ok()?;
    let msg_id = val.get("id")?.as_str()?.parse::<u64>().ok()?;
    Some((ch_id, msg_id))
}

fn infer_attachment_mime(filename: &str) -> &'static str {
    let low = filename.to_ascii_lowercase();
    if low.ends_with(".jpg") || low.ends_with(".jpeg") {
        "image/jpeg"
    } else if low.ends_with(".webp") {
        "image/webp"
    } else if low.ends_with(".gif") {
        "image/gif"
    } else {
        "image/png"
    }
}

pub async fn send_interaction_callback_with_file(
    http: &Client,
    interaction_id: &str,
    interaction_token: &str,
    mut payload: Value,
    filename: &str,
    file_bytes: Vec<u8>,
) -> Result<(), String> {
    if let Some(data_obj) = payload.get_mut("data").and_then(Value::as_object_mut) {
        data_obj.insert(
            "attachments".to_string(),
            json!([{ "id": 0, "filename": filename }]),
        );
    }
    let part = multipart::Part::bytes(file_bytes)
        .file_name(filename.to_string())
        .mime_str(infer_attachment_mime(filename))
        .map_err(|e| format!("Multipart mime error: {e}"))?;
    let form = multipart::Form::new()
        .text("payload_json", payload.to_string())
        .part("files[0]", part);

    let url = format!("{DISCORD_API}/interactions/{interaction_id}/{interaction_token}/callback");
    let resp = http
        .post(&url)
        .multipart(form)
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

fn build_multipart_payload(
    mut payload: Value,
    filename: &str,
    file_bytes: Vec<u8>,
) -> Result<multipart::Form, String> {
    if let Some(obj) = payload.as_object_mut() {
        obj.insert(
            "attachments".to_string(),
            json!([{ "id": 0, "filename": filename }]),
        );
    }
    let part = multipart::Part::bytes(file_bytes)
        .file_name(filename.to_string())
        .mime_str(infer_attachment_mime(filename))
        .map_err(|e| format!("Multipart mime error: {e}"))?;
    Ok(multipart::Form::new()
        .text("payload_json", payload.to_string())
        .part("files[0]", part))
}

pub async fn edit_original_interaction_with_file(
    http: &Client,
    app_id: u64,
    interaction_token: &str,
    payload: Value,
    filename: &str,
    file_bytes: Vec<u8>,
) -> Option<(u64, u64)> {
    let url = format!("{DISCORD_API}/webhooks/{app_id}/{interaction_token}/messages/@original");
    let form = build_multipart_payload(payload, filename, file_bytes).ok()?;
    let resp = http.patch(&url).multipart(form).send().await.ok()?;
    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        eprintln!("[Discord UI] edit_original_interaction_with_file failed ({status}): {body}");
        return None;
    }
    let val = resp.json::<Value>().await.ok()?;
    let ch_id = val.get("channel_id")?.as_str()?.parse::<u64>().ok()?;
    let msg_id = val.get("id")?.as_str()?.parse::<u64>().ok()?;
    Some((ch_id, msg_id))
}

pub async fn send_channel_reply_with_file(
    http: &Client,
    state: &AppState,
    channel_id: &str,
    message_id: Option<&str>,
    mut payload: Value,
    filename: &str,
    file_bytes: Vec<u8>,
) -> Option<(u64, u64)> {
    if let (Some(mid), Some(obj)) = (message_id, payload.as_object_mut()) {
        obj.insert(
            "message_reference".to_string(),
            json!({
                "message_id": mid,
                "fail_if_not_exists": false
            }),
        );
        if !obj.contains_key("allowed_mentions") {
            obj.insert(
                "allowed_mentions".to_string(),
                json!({ "replied_user": false }),
            );
        }
    }
    let url = format!("{DISCORD_API}/channels/{channel_id}/messages");
    let form = build_multipart_payload(payload, filename, file_bytes).ok()?;
    let resp = http
        .post(&url)
        .header("Authorization", format!("Bot {}", state.config.token))
        .multipart(form)
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        state.log_err(format!(
            "[Discord UI] Failed to send reply with file ({status}): {text}"
        ));
        return None;
    }
    let val = resp.json::<Value>().await.ok()?;
    let ch = val.get("channel_id")?.as_str()?.parse::<u64>().ok()?;
    let mid = val.get("id")?.as_str()?.parse::<u64>().ok()?;
    Some((ch, mid))
}

pub async fn patch_channel_message_with_file(
    http: &Client,
    state: &AppState,
    channel_id: u64,
    message_id: u64,
    payload: Value,
    filename: &str,
    file_bytes: Vec<u8>,
) -> Result<(), u16> {
    let url = format!("{DISCORD_API}/channels/{channel_id}/messages/{message_id}");
    let form = build_multipart_payload(payload, filename, file_bytes).map_err(|_| 400u16)?;
    let resp = tokio::time::timeout(
        Duration::from_secs(8),
        http.patch(&url)
            .header("Authorization", format!("Bot {}", state.config.token))
            .multipart(form)
            .send(),
    )
    .await
    .map_err(|_| 408u16)?
    .map_err(|_| 500u16)?;
    if resp.status().is_success() {
        Ok(())
    } else {
        Err(resp.status().as_u16())
    }
}

pub async fn send_channel_reply(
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
        if !obj.contains_key("allowed_mentions") {
            obj.insert(
                "allowed_mentions".to_string(),
                json!({ "replied_user": false }),
            );
        }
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

/// Sends a message to a specific Discord channel and returns a descriptive error on failure.
pub async fn send_channel_message_checked(
    http: &Client,
    state: &AppState,
    channel_id: u64,
    payload: Value,
) -> Result<(u64, u64), String> {
    let url = format!("{DISCORD_API}/channels/{channel_id}/messages");
    let resp = http
        .post(&url)
        .header("Authorization", format!("Bot {}", state.config.token))
        .json(&payload)
        .send()
        .await
        .map_err(|e| format!("❌ Gagal menghubungi Discord API: {e}"))?;

    let status = resp.status();
    if status.is_success() {
        let val = resp
            .json::<Value>()
            .await
            .map_err(|e| format!("❌ Respons Discord tidak valid: {e}"))?;
        let ch = val
            .get("channel_id")
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(channel_id);
        let mid = val
            .get("id")
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);
        return Ok((ch, mid));
    }

    let raw_body = resp.text().await.unwrap_or_default();
    let parsed: Option<Value> = serde_json::from_str(&raw_body).ok();
    let api_msg = parsed
        .as_ref()
        .and_then(|v| v.get("message").and_then(Value::as_str))
        .unwrap_or(&raw_body);
    let api_code = parsed
        .as_ref()
        .and_then(|v| v.get("code").and_then(Value::as_u64));

    Err(match (status.as_u16(), api_code) {
        (_, Some(50007)) => {
            "🔒 Tidak bisa mengirim DM ke user ini: DM mereka tertutup, memblokir bot, atau tidak satu server dengan bot.".to_string()
        }
        (403, _) => format!(
            "🔒 Bot tidak punya akses atau izin **Send Messages** di channel `{channel_id}` ({api_msg})."
        ),
        (404, _) => format!(
            "❌ Channel `{channel_id}` tidak ditemukan atau bot tidak berada di server tersebut (jika itu User ID, gunakan `dm {channel_id} <pesan>`)."
        ),
        (400, _) => format!(
            "❌ Channel `{channel_id}` menolak pesan (pastikan ID adalah text/thread channel): {api_msg}"
        ),
        (429, _) => "⏱️ Terkena rate limit Discord saat mengirim pesan. Coba lagi sebentar.".to_string(),
        _ => format!("❌ Gagal mengirim pesan ke `{channel_id}` ({status}): {api_msg}"),
    })
}

/// Opens (or retrieves) a DM channel with a Discord user by user ID.
pub async fn open_dm_channel(
    http: &Client,
    state: &AppState,
    user_id: u64,
) -> Result<u64, String> {
    let url = format!("{DISCORD_API}/users/@me/channels");
    let resp = http
        .post(&url)
        .header("Authorization", format!("Bot {}", state.config.token))
        .json(&json!({ "recipient_id": user_id.to_string() }))
        .send()
        .await
        .map_err(|e| format!("❌ Gagal menghubungi Discord API: {e}"))?;

    let status = resp.status();
    if status.is_success() {
        let val = resp
            .json::<Value>()
            .await
            .map_err(|e| format!("❌ Respons Discord tidak valid: {e}"))?;
        let dm_ch_id = val
            .get("id")
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<u64>().ok())
            .filter(|&id| id > 0)
            .ok_or_else(|| {
                "❌ Discord tidak mengembalikan ID DM channel yang valid.".to_string()
            })?;
        return Ok(dm_ch_id);
    }

    let raw_body = resp.text().await.unwrap_or_default();
    let parsed: Option<Value> = serde_json::from_str(&raw_body).ok();
    let api_msg = parsed
        .as_ref()
        .and_then(|v| v.get("message").and_then(Value::as_str))
        .unwrap_or(&raw_body);
    let api_code = parsed
        .as_ref()
        .and_then(|v| v.get("code").and_then(Value::as_u64));

    Err(match (status.as_u16(), api_code) {
        (403, _) | (_, Some(50007)) => format!(
            "🔒 Tidak bisa membuka DM dengan <@{user_id}> (`{user_id}`): user menutup DM, memblokir bot, atau tidak satu server dengan bot."
        ),
        (404, _) => format!("❌ User `{user_id}` tidak ditemukan."),
        (400, _) => format!("❌ User `{user_id}` tidak valid untuk dikirimi DM ({api_msg})."),
        (429, _) => "⏱️ Terkena rate limit Discord saat membuka DM. Coba lagi sebentar.".to_string(),
        _ => format!("❌ Gagal membuka DM ke `{user_id}` ({status}): {api_msg}"),
    })
}

/// Splits long text into Discord-safe chunks and sends them sequentially to `channel_id`.
pub async fn send_chunked_text_checked(
    http: &Client,
    state: &AppState,
    channel_id: u64,
    text: &str,
) -> Result<usize, String> {
    let chunks = crate::ai::split_discord_chunks(text, 1950);
    let total = chunks.len();
    for chunk in chunks {
        let payload = json!({
            "content": chunk,
            "allowed_mentions": { "parse": ["users"] }
        });
        send_channel_message_checked(http, state, channel_id, payload).await?;
    }
    Ok(total)
}
