use std::collections::HashMap;

use serde_json::Value;

use crate::{
    discord::rest::{store_text_channels_from_slice, store_voice_channels_from_slice},
    state::AppState,
};

pub fn cache_user_profile(
    state: &AppState,
    guild_id: Option<u64>,
    channel_id: u64,
    user: &Value,
    member: Option<&Value>,
    bot_id: Option<u64>,
) {
    if user.get("bot").and_then(Value::as_bool) == Some(true) {
        return;
    }
    let Some(uid) = user
        .get("id")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok())
    else {
        return;
    };
    if bot_id == Some(uid) {
        return;
    }

    let username = user.get("username").and_then(Value::as_str);
    let global_name = user.get("global_name").and_then(Value::as_str);
    let nick = member
        .and_then(|m| m.get("nick"))
        .and_then(Value::as_str);

    if let Some(gid) = guild_id {
        state.remember_guild_member_names(gid, uid, &[username, global_name, nick]);
    }
    if channel_id != 0 {
        for n in [username, global_name, nick].into_iter().flatten() {
            state.remember_ai_user(channel_id, uid, n);
        }
    }
}

pub fn ingest_guild_create(state: &AppState, d: &Value) -> Option<(u64, Vec<u64>)> {
    let guild_id = d.get("id").and_then(Value::as_str)?.parse::<u64>().ok()?;
    let bot_id = state.bot_id.read().ok().and_then(|g| *g);

    if let Some(name) = d.get("name").and_then(Value::as_str) {
        if let Ok(mut names) = state.guild_names.write() {
            names.insert(guild_id, name.to_string());
        }
    }

    if let Some(owner_id) = d
        .get("owner_id")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok())
    {
        if let Ok(mut owners) = state.guild_owners.write() {
            owners.insert(guild_id, owner_id);
        }
    }

    if let Some(roles) = d.get("roles").and_then(Value::as_array) {
        let mut perm_map = HashMap::new();
        let mut pos_map = HashMap::new();
        for role in roles {
            let Some(rid) = role
                .get("id")
                .and_then(Value::as_str)
                .and_then(|s| s.parse::<u64>().ok())
            else {
                continue;
            };
            if let Some(perms) = role
                .get("permissions")
                .and_then(Value::as_str)
                .and_then(|s| s.parse::<u64>().ok())
            {
                perm_map.insert(rid, perms);
            }
            if let Some(pos) = role.get("position").and_then(Value::as_i64) {
                pos_map.insert(rid, pos);
            }
        }
        if let Ok(mut all_roles) = state.guild_roles.write() {
            all_roles.insert(guild_id, perm_map);
        }
        if let Ok(mut all_pos) = state.guild_role_positions.write() {
            all_pos.insert(guild_id, pos_map);
        }
    }

    let mut active_text_channels: Vec<(u64, u64)> = Vec::new();
    if let Some(channels) = d.get("channels").and_then(Value::as_array) {
        store_voice_channels_from_slice(state, guild_id, channels);
        store_text_channels_from_slice(state, guild_id, channels);
        for ch in channels {
            let kind = ch.get("type").and_then(Value::as_u64).unwrap_or(255);
            if kind != 0 && kind != 5 {
                continue;
            }
            let Some(cid) = ch
                .get("id")
                .and_then(Value::as_str)
                .and_then(|s| s.parse::<u64>().ok())
            else {
                continue;
            };
            let last_mid = ch
                .get("last_message_id")
                .and_then(Value::as_str)
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            if last_mid > 0 {
                active_text_channels.push((last_mid, cid));
            }
        }
        active_text_channels.sort_by_key(|a| std::cmp::Reverse(a.0));
    }

    if let Some(members) = d.get("members").and_then(Value::as_array) {
        for member in members {
            if let Some(user) = member.get("user") {
                cache_user_profile(state, Some(guild_id), 0, user, Some(member), bot_id);
            }
        }
    }

    if let Ok(mut user_vc) = state.user_voice_channels.write() {
        user_vc.retain(|&(g, _), _| g != guild_id);
        if let Some(vstates) = d.get("voice_states").and_then(Value::as_array) {
            for vs in vstates {
                if let Some(member) = vs.get("member") {
                    if let Some(user) = member.get("user") {
                        cache_user_profile(state, Some(guild_id), 0, user, Some(member), bot_id);
                    }
                }
                if vs
                    .pointer("/member/user/bot")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                {
                    continue;
                }
                let uid = vs
                    .get("user_id")
                    .and_then(Value::as_str)
                    .and_then(|s| s.parse::<u64>().ok());
                let cid = vs
                    .get("channel_id")
                    .and_then(Value::as_str)
                    .and_then(|s| s.parse::<u64>().ok());
                if let (Some(u), Some(c)) = (uid, cid) {
                    user_vc.insert((guild_id, u), c);
                }
            }
        }
    }

    let text_ids = active_text_channels
        .into_iter()
        .take(5)
        .map(|(_, cid)| cid)
        .collect();
    Some((guild_id, text_ids))
}

pub fn ingest_guild_update(state: &AppState, d: &Value) {
    let Some(guild_id) = d
        .get("id")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok())
    else {
        return;
    };
    if let Some(name) = d.get("name").and_then(Value::as_str) {
        if let Ok(mut names) = state.guild_names.write() {
            names.insert(guild_id, name.to_string());
        }
    }
    if let Some(owner_id) = d
        .get("owner_id")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok())
    {
        if let Ok(mut owners) = state.guild_owners.write() {
            owners.insert(guild_id, owner_id);
        }
    }
}

pub fn ingest_guild_delete(state: &AppState, d: &Value) {
    // Ignore temporary outages (`unavailable: true`)
    if d.get("unavailable").and_then(Value::as_bool) == Some(true) {
        return;
    }
    let Some(guild_id) = d
        .get("id")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok())
    else {
        return;
    };
    if let Ok(mut names) = state.guild_names.write() {
        names.remove(&guild_id);
    }
    if let Ok(mut owners) = state.guild_owners.write() {
        owners.remove(&guild_id);
    }
    if let Ok(mut roles) = state.guild_roles.write() {
        roles.remove(&guild_id);
    }
    if let Ok(mut pos) = state.guild_role_positions.write() {
        pos.remove(&guild_id);
    }
    if let Ok(mut channels) = state.voice_channels.write() {
        channels.remove(&guild_id);
    }
    if let Ok(mut text_ch) = state.text_channels.write() {
        text_ch.remove(&guild_id);
    }
    if let Ok(mut user_vc) = state.user_voice_channels.write() {
        user_vc.retain(|&(g, _), _| g != guild_id);
    }
    if let Ok(mut members) = state.guild_members.write() {
        members.remove(&guild_id);
    }
    if let Ok(mut blocked) = state.guild_member_search_blocked.write() {
        blocked.remove(&guild_id);
    }
}

pub fn ingest_guild_role_upsert(state: &AppState, d: &Value) {
    let Some(guild_id) = d
        .get("guild_id")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok())
    else {
        return;
    };
    let Some(role) = d.get("role") else {
        return;
    };
    let (Some(rid), Some(perms)) = (
        role.get("id")
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<u64>().ok()),
        role.get("permissions")
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<u64>().ok()),
    ) else {
        return;
    };
    if let Ok(mut all_roles) = state.guild_roles.write() {
        all_roles.entry(guild_id).or_default().insert(rid, perms);
    }
    if let Some(pos) = role.get("position").and_then(Value::as_i64) {
        if let Ok(mut all_pos) = state.guild_role_positions.write() {
            all_pos.entry(guild_id).or_default().insert(rid, pos);
        }
    }
}

pub fn ingest_guild_role_delete(state: &AppState, d: &Value) {
    let (Some(guild_id), Some(role_id)) = (
        d.get("guild_id")
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<u64>().ok()),
        d.get("role_id")
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<u64>().ok()),
    ) else {
        return;
    };
    if let Ok(mut all_roles) = state.guild_roles.write() {
        if let Some(map) = all_roles.get_mut(&guild_id) {
            map.remove(&role_id);
        }
    }
    if let Ok(mut all_pos) = state.guild_role_positions.write() {
        if let Some(map) = all_pos.get_mut(&guild_id) {
            map.remove(&role_id);
        }
    }
}
