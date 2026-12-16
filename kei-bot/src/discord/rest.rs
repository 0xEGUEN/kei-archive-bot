use std::{sync::Arc, time::Duration};

use reqwest::Client;
use serde_json::{json, Value};

use crate::state::{AppState, BotCommand, VoiceChannelEntry};

pub const DISCORD_API: &str = "https://discord.com/api/v10";

// ADMINISTRATOR (1<<3) | MANAGE_CHANNELS (1<<4) | MANAGE_GUILD (1<<5) | MOVE_MEMBERS (1<<24)
pub const ALLOWED_PERMS_MASK: u64 = (1 << 3) | (1 << 4) | (1 << 5) | (1 << 24);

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

    let has_known_owners = state.config.owner_id.is_some()
        || state
            .app_owner_ids
            .read()
            .map(|owners| !owners.is_empty())
            .unwrap_or(false);
    if has_known_owners {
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

/// Ensures the bot has (or is connecting to) a voice channel for playback.
/// Returns `true` if a target already exists or a join/target command was dispatched.
pub fn ensure_voice_for_play(state: &AppState, guild_id: Option<u64>, user_id: Option<u64>) -> bool {
    if state.target().is_none() || state.is_paused() {
        if let (Some(gid), Some(uid)) = (guild_id, user_id) {
            if let Some(ch) = state.user_voice_channel(gid, uid) {
                state.send_cmd(BotCommand::SetTarget {
                    guild_id: gid,
                    channel_id: ch,
                });
                return true;
            }
        }
        if state.target().is_some() && state.is_paused() {
            state.send_cmd(BotCommand::JoinOrReconnect);
            return true;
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
