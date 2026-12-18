use std::sync::Arc;

use reqwest::Client;
use serde_json::{json, Value};

use crate::{
    discord::rest::{
        bulk_delete_messages, edit_original_interaction, fetch_recent_messages,
        send_interaction_callback, user_can_manage_messages_interaction, PERM_MANAGE_MESSAGES,
    },
    moderation_tools::{self, WarnEntry},
    state::AppState,
};

pub const PERM_KICK_MEMBERS: u64 = 1 << 1;
pub const PERM_BAN_MEMBERS: u64 = 1 << 2;
pub const PERM_ADMINISTRATOR: u64 = 1 << 3;
pub const PERM_MODERATE_MEMBERS: u64 = 1 << 40;

fn get_option_str<'a>(interaction: &'a Value, name: &str) -> Option<&'a str> {
    interaction
        .pointer("/data/options")
        .and_then(Value::as_array)?
        .iter()
        .find(|o| o.get("name").and_then(Value::as_str) == Some(name))
        .and_then(|o| o.get("value").and_then(Value::as_str))
}

fn get_option_i64(interaction: &Value, name: &str) -> Option<i64> {
    interaction
        .pointer("/data/options")
        .and_then(Value::as_array)?
        .iter()
        .find(|o| o.get("name").and_then(Value::as_str) == Some(name))
        .and_then(|o| o.get("value").and_then(Value::as_i64))
}

fn has_guild_mod_perm(state: &AppState, interaction: &Value, guild_id: u64, required_bit: u64) -> bool {
    let uid = interaction
        .pointer("/member/user/id")
        .or_else(|| interaction.pointer("/user/id"))
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok());

    if let (Some(u), Ok(owners)) = (uid, state.guild_owners.read()) {
        if owners.get(&guild_id).copied() == Some(u) {
            return true;
        }
    }

    if let Some(perms) = interaction
        .pointer("/member/permissions")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok())
    {
        return (perms & (PERM_ADMINISTRATOR | required_bit)) != 0;
    }

    false
}

fn highest_role_pos(
    state: &AppState,
    guild_id: u64,
    role_ids: Option<&Vec<Value>>,
) -> Option<i64> {
    let roles_arr = role_ids?;
    let all_pos = state.guild_role_positions.read().ok()?;
    let guild_map = all_pos.get(&guild_id)?;
    let mut max_pos = guild_map.get(&guild_id).copied().unwrap_or(0);
    for r in roles_arr {
        if let Some(rid) = r.as_str().and_then(|s| s.parse::<u64>().ok()) {
            if let Some(&pos) = guild_map.get(&rid) {
                if pos > max_pos {
                    max_pos = pos;
                }
            }
        }
    }
    Some(max_pos)
}

fn validate_target_hierarchy(
    state: &AppState,
    interaction: &Value,
    guild_id: u64,
    actor_id: Option<u64>,
    target_id: u64,
    action_label: &str,
) -> Result<(), String> {
    if actor_id == Some(target_id) {
        return Err(format!("❌ Kamu tidak bisa **{action_label}** dirimu sendiri."));
    }
    let bot_id = state.bot_id.read().ok().and_then(|g| *g);
    if bot_id == Some(target_id) {
        return Err(format!("❌ Aku tidak bisa **{action_label}** diriku sendiri."));
    }
    let guild_owner_id = state
        .guild_owners
        .read()
        .ok()
        .and_then(|o| o.get(&guild_id).copied());
    if guild_owner_id == Some(target_id) {
        return Err(format!("🔒 Tidak bisa **{action_label}** pemilik server."));
    }
    // Server owner bypasses role hierarchy checks against members
    if actor_id.is_some() && guild_owner_id == actor_id {
        return Ok(());
    }

    let actor_roles = interaction.pointer("/member/roles").and_then(Value::as_array);
    let target_roles_path = format!("/data/resolved/members/{target_id}/roles");
    let target_roles = interaction.pointer(&target_roles_path).and_then(Value::as_array);

    if let (Some(a_pos), Some(t_pos)) = (
        highest_role_pos(state, guild_id, actor_roles),
        highest_role_pos(state, guild_id, target_roles),
    ) {
        if a_pos <= t_pos {
            return Err(format!(
                "🔒 Tidak bisa **{action_label}** <@{target_id}> karena posisi role target lebih tinggi atau setara dengan role kamu."
            ));
        }
    }
    Ok(())
}

fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max.saturating_sub(3)).collect();
        out.push_str("...");
        out
    }
}

fn format_target_label(interaction: &Value, target_id: u64) -> String {
    let ptr = format!("/data/resolved/users/{target_id}");
    if let Some(u) = interaction.pointer(&ptr) {
        let name = u
            .get("global_name")
            .or_else(|| u.get("username"))
            .and_then(Value::as_str)
            .unwrap_or("User");
        return format!("{name} (<@{target_id}>)");
    }
    format!("<@{target_id}>")
}

async fn reply_ephemeral(http: &Client, id: &str, token: &str, text: &str) {
    let _ = send_interaction_callback(
        http,
        id,
        token,
        json!({
            "type": 4,
            "data": { "content": text, "flags": 64 }
        }),
    )
    .await;
}

fn build_warnings_panel(
    guild_id: u64,
    target_id: u64,
    target_label: &str,
    warns: &[WarnEntry],
    notice: Option<&str>,
) -> Value {
    let _ = guild_id;
    let desc = if warns.is_empty() {
        format!("✅ {target_label} bersih — belum memiliki catatan warn.")
    } else {
        let mut lines = Vec::with_capacity(warns.len());
        for w in warns.iter().rev().take(10) {
            let ts_tag = if w.timestamp > 0 {
                format!(" • <t:{}:R>", w.timestamp)
            } else {
                String::new()
            };
            lines.push(format!(
                "**#{id}** — {reason}\n> Moderator: `{mod_name}`{ts_tag}",
                id = w.id,
                reason = w.reason,
                mod_name = w.mod_name
            ));
        }
        let extra = if warns.len() > 10 {
            format!("\n\n*...dan {} warn lainnya (total: {}).*", warns.len() - 10, warns.len())
        } else {
            String::new()
        };
        format!(
            "Daftar peringatan untuk {target_label} (Total: **{}**):\n\n{}{extra}",
            warns.len(),
            lines.join("\n\n")
        )
    };

    let full_desc = truncate_chars(
        &match notice {
            Some(n) => format!("✅ **{n}**\n\n{desc}"),
            None => desc,
        },
        4090,
    );
    let color = if warns.is_empty() { 0x2ECC71u32 } else { 0xF1C40Fu32 };

    json!({
        "embeds": [{
            "title": "⚠️ Daftar Peringatan (Warnings)",
            "color": color,
            "description": full_desc,
            "footer": { "text": format!("User ID: {target_id} • /warn & /warnings") }
        }],
        "allowed_mentions": { "parse": [] },
        "components": [{
            "type": 1,
            "components": [
                {
                    "type": 2,
                    "style": 2,
                    "label": "🗑️ Hapus Warn Terakhir",
                    "custom_id": format!("mod:popwarn:{target_id}"),
                    "disabled": warns.is_empty()
                },
                {
                    "type": 2,
                    "style": 4,
                    "label": "🧹 Hapus Semua Warn",
                    "custom_id": format!("mod:clearwarns:{target_id}"),
                    "disabled": warns.is_empty()
                },
                {
                    "type": 2,
                    "style": 2,
                    "label": "🔃 Refresh",
                    "custom_id": format!("mod:refreshwarns:{target_id}")
                }
            ]
        }]
    })
}

pub fn is_mod_slash_command(name: &str) -> bool {
    matches!(
        name,
        "kick" | "ban" | "unban" | "timeout" | "untimeout" | "warn" | "warnings" | "purge"
    )
}

#[allow(clippy::too_many_arguments)]
pub async fn handle_mod_slash(
    http: &Client,
    state: &Arc<AppState>,
    interaction: &Value,
    id: &str,
    token: &str,
    guild_id: Option<u64>,
    user_id: Option<u64>,
    username: &str,
    name: &str,
) {
    let Some(gid) = guild_id else {
        reply_ephemeral(http, id, token, "❌ Perintah moderasi hanya bisa dipakai di dalam server.").await;
        return;
    };

    match name {
        "kick" => {
            if !has_guild_mod_perm(state, interaction, gid, PERM_KICK_MEMBERS) {
                reply_ephemeral(http, id, token, "🔒 Kamu perlu izin **Kick Members** atau **Administrator**.").await;
                return;
            }
            let Some(target_id) = get_option_str(interaction, "user").and_then(|s| s.parse::<u64>().ok()) else {
                reply_ephemeral(http, id, token, "❌ Target user tidak valid.").await;
                return;
            };
            if let Err(err) = validate_target_hierarchy(state, interaction, gid, user_id, target_id, "kick") {
                reply_ephemeral(http, id, token, &err).await;
                return;
            }
            let reason = get_option_str(interaction, "reason")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Tidak ada alasan");
            let audit_reason = format!("Oleh {username}: {reason}");
            let target_label = format_target_label(interaction, target_id);

            match moderation_tools::kick_member(http, state, gid, target_id, &audit_reason).await {
                Ok(()) => {
                    state.log(format!("[Mod] {username} kicked {target_id} in guild {gid} ({reason})"));
                    let _ = send_interaction_callback(
                        http,
                        id,
                        token,
                        json!({
                            "type": 4,
                            "data": {
                                "embeds": [{
                                    "title": "👢 Member Di-kick",
                                    "color": 0xE67E22u32,
                                    "description": truncate_chars(&format!("**Target:** {target_label}\n**Moderator:** `{username}`\n**Alasan:** {reason}"), 4090),
                                    "footer": { "text": format!("User ID: {target_id}") }
                                }],
                                "allowed_mentions": { "parse": [] }
                            }
                        }),
                    )
                    .await;
                }
                Err(err) => reply_ephemeral(http, id, token, &err).await,
            }
        }
        "ban" => {
            if !has_guild_mod_perm(state, interaction, gid, PERM_BAN_MEMBERS) {
                reply_ephemeral(http, id, token, "🔒 Kamu perlu izin **Ban Members** atau **Administrator**.").await;
                return;
            }
            let Some(target_id) = get_option_str(interaction, "user").and_then(|s| s.parse::<u64>().ok()) else {
                reply_ephemeral(http, id, token, "❌ Target user tidak valid.").await;
                return;
            };
            if let Err(err) = validate_target_hierarchy(state, interaction, gid, user_id, target_id, "ban") {
                reply_ephemeral(http, id, token, &err).await;
                return;
            }
            let delete_days = get_option_i64(interaction, "delete_days")
                .unwrap_or(0)
                .clamp(0, 7) as u64;
            let reason = get_option_str(interaction, "reason")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Tidak ada alasan");
            let audit_reason = format!("Oleh {username}: {reason}");
            let target_label = format_target_label(interaction, target_id);

            match moderation_tools::ban_member(http, state, gid, target_id, delete_days, &audit_reason).await {
                Ok(()) => {
                    state.log(format!("[Mod] {username} banned {target_id} in guild {gid} (del={delete_days}d, {reason})"));
                    let del_info = if delete_days > 0 {
                        format!("\n**Hapus Pesan:** `{delete_days} hari terakhir`")
                    } else {
                        String::new()
                    };
                    let _ = send_interaction_callback(
                        http,
                        id,
                        token,
                        json!({
                            "type": 4,
                            "data": {
                                "embeds": [{
                                    "title": "🔨 Member Di-ban",
                                    "color": 0xED4245u32,
                                    "description": truncate_chars(&format!("**Target:** {target_label}\n**Moderator:** `{username}`\n**Alasan:** {reason}{del_info}"), 4090),
                                    "footer": { "text": format!("User ID: {target_id}") }
                                }],
                                "allowed_mentions": { "parse": [] }
                            }
                        }),
                    )
                    .await;
                }
                Err(err) => reply_ephemeral(http, id, token, &err).await,
            }
        }
        "unban" => {
            if !has_guild_mod_perm(state, interaction, gid, PERM_BAN_MEMBERS) {
                reply_ephemeral(http, id, token, "🔒 Kamu perlu izin **Ban Members** atau **Administrator**.").await;
                return;
            }
            let raw_id = get_option_str(interaction, "user_id").unwrap_or("").trim();
            let clean_id = raw_id
                .trim_start_matches("<@")
                .trim_start_matches('!')
                .trim_end_matches('>');
            let Ok(target_id) = clean_id.parse::<u64>() else {
                reply_ephemeral(http, id, token, "❌ Masukkan User ID berupa angka yang valid (contoh: `123456789012345678`).").await;
                return;
            };
            let reason = get_option_str(interaction, "reason")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Unban oleh admin");
            let audit_reason = format!("Oleh {username}: {reason}");

            match moderation_tools::unban_member(http, state, gid, target_id, &audit_reason).await {
                Ok(()) => {
                    state.log(format!("[Mod] {username} unbanned {target_id} in guild {gid}"));
                    let _ = send_interaction_callback(
                        http,
                        id,
                        token,
                        json!({
                            "type": 4,
                            "data": {
                                "embeds": [{
                                    "title": "🔓 Ban Dicabut (Unban)",
                                    "color": 0x2ECC71u32,
                                    "description": truncate_chars(&format!("**Target:** <@{target_id}> (`{target_id}`)\n**Moderator:** `{username}`\n**Alasan:** {reason}"), 4090)
                                }],
                                "allowed_mentions": { "parse": [] }
                            }
                        }),
                    )
                    .await;
                }
                Err(err) => reply_ephemeral(http, id, token, &err).await,
            }
        }
        "timeout" => {
            if !has_guild_mod_perm(state, interaction, gid, PERM_MODERATE_MEMBERS) {
                reply_ephemeral(http, id, token, "🔒 Kamu perlu izin **Timeout Members** (`Moderate Members`) atau **Administrator**.").await;
                return;
            }
            let Some(target_id) = get_option_str(interaction, "user").and_then(|s| s.parse::<u64>().ok()) else {
                reply_ephemeral(http, id, token, "❌ Target user tidak valid.").await;
                return;
            };
            if let Err(err) = validate_target_hierarchy(state, interaction, gid, user_id, target_id, "timeout") {
                reply_ephemeral(http, id, token, &err).await;
                return;
            }
            let raw_dur = get_option_str(interaction, "duration").unwrap_or("");
            let secs = match moderation_tools::parse_timeout_duration(raw_dur) {
                Ok(s) => s,
                Err(err) => {
                    reply_ephemeral(http, id, token, &format!("❌ {err}")).await;
                    return;
                }
            };
            let reason = get_option_str(interaction, "reason")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Tidak ada alasan");
            let audit_reason = format!("Oleh {username}: {reason}");
            let until_unix = moderation_tools::now_unix_secs().saturating_add(secs);
            let until_iso = moderation_tools::unix_to_iso8601_utc(until_unix);
            let dur_label = moderation_tools::format_duration_human(secs);
            let target_label = format_target_label(interaction, target_id);

            match moderation_tools::set_member_timeout(
                http,
                state,
                gid,
                target_id,
                Some(&until_iso),
                &audit_reason,
            )
            .await
            {
                Ok(()) => {
                    state.log(format!("[Mod] {username} timed out {target_id} for {dur_label} in guild {gid}"));
                    let _ = send_interaction_callback(
                        http,
                        id,
                        token,
                        json!({
                            "type": 4,
                            "data": {
                                "embeds": [{
                                    "title": "🔇 Member Di-timeout (Mute)",
                                    "color": 0xF39C12u32,
                                    "description": truncate_chars(
                                        &format!(
                                            "**Target:** {target_label}\n**Durasi:** `{dur_label}` *(berakhir <t:{until_unix}:R>)*\n**Moderator:** `{username}`\n**Alasan:** {reason}"
                                        ),
                                        4090,
                                    ),
                                    "footer": { "text": format!("User ID: {target_id}") }
                                }],
                                "allowed_mentions": { "parse": [] }
                            }
                        }),
                    )
                    .await;
                }
                Err(err) => reply_ephemeral(http, id, token, &err).await,
            }
        }
        "untimeout" => {
            if !has_guild_mod_perm(state, interaction, gid, PERM_MODERATE_MEMBERS) {
                reply_ephemeral(http, id, token, "🔒 Kamu perlu izin **Timeout Members** (`Moderate Members`) atau **Administrator**.").await;
                return;
            }
            let Some(target_id) = get_option_str(interaction, "user").and_then(|s| s.parse::<u64>().ok()) else {
                reply_ephemeral(http, id, token, "❌ Target user tidak valid.").await;
                return;
            };
            if let Err(err) = validate_target_hierarchy(state, interaction, gid, user_id, target_id, "lepas timeout") {
                reply_ephemeral(http, id, token, &err).await;
                return;
            }
            let reason = get_option_str(interaction, "reason")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Timeout dilepas oleh admin");
            let audit_reason = format!("Oleh {username}: {reason}");
            let target_label = format_target_label(interaction, target_id);

            match moderation_tools::set_member_timeout(http, state, gid, target_id, None, &audit_reason).await {
                Ok(()) => {
                    state.log(format!("[Mod] {username} removed timeout for {target_id} in guild {gid}"));
                    let _ = send_interaction_callback(
                        http,
                        id,
                        token,
                        json!({
                            "type": 4,
                            "data": {
                                "embeds": [{
                                    "title": "🔊 Timeout Dilepas",
                                    "color": 0x2ECC71u32,
                                    "description": truncate_chars(&format!("**Target:** {target_label}\n**Moderator:** `{username}`\n**Alasan:** {reason}"), 4090),
                                    "footer": { "text": format!("User ID: {target_id}") }
                                }],
                                "allowed_mentions": { "parse": [] }
                            }
                        }),
                    )
                    .await;
                }
                Err(err) => reply_ephemeral(http, id, token, &err).await,
            }
        }
        "warn" => {
            if !has_guild_mod_perm(state, interaction, gid, PERM_MODERATE_MEMBERS) {
                reply_ephemeral(http, id, token, "🔒 Kamu perlu izin **Timeout Members** (`Moderate Members`) atau **Administrator**.").await;
                return;
            }
            let Some(target_id) = get_option_str(interaction, "user").and_then(|s| s.parse::<u64>().ok()) else {
                reply_ephemeral(http, id, token, "❌ Target user tidak valid.").await;
                return;
            };
            if let Err(err) = validate_target_hierarchy(state, interaction, gid, user_id, target_id, "warn") {
                reply_ephemeral(http, id, token, &err).await;
                return;
            }
            let reason = get_option_str(interaction, "reason")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Melanggar aturan server");
            let (entry, total) = moderation_tools::add_warn(
                state,
                gid,
                target_id,
                reason,
                username,
                user_id.unwrap_or(0),
            );
            let target_label = format_target_label(interaction, target_id);
            state.log(format!("[Mod] {username} warned {target_id} (#{}, total={total}): {reason}", entry.id));

            let _ = send_interaction_callback(
                http,
                id,
                token,
                json!({
                    "type": 4,
                    "data": {
                        "embeds": [{
                            "title": "⚠️ Peringatan Diberikan (Warn)",
                            "color": 0xF1C40Fu32,
                            "description": format!(
                                "**Target:** {target_label}\n**Moderator:** `{username}`\n**Alasan:** {}\n**Warn ID:** `#{}` • **Total Warn:** `{total}`",
                                entry.reason, entry.id
                            ),
                            "footer": { "text": format!("User ID: {target_id} • Cek daftar dengan /warnings") }
                        }],
                        "allowed_mentions": { "parse": [] }
                    }
                }),
            )
            .await;
        }
        "warnings" => {
            if !has_guild_mod_perm(state, interaction, gid, PERM_MODERATE_MEMBERS) {
                reply_ephemeral(http, id, token, "🔒 Kamu perlu izin **Timeout Members** (`Moderate Members`) atau **Administrator**.").await;
                return;
            }
            let Some(target_id) = get_option_str(interaction, "user").and_then(|s| s.parse::<u64>().ok()) else {
                reply_ephemeral(http, id, token, "❌ Target user tidak valid.").await;
                return;
            };
            let target_label = format_target_label(interaction, target_id);
            let warns = moderation_tools::list_warns(state, gid, target_id);
            let _ = send_interaction_callback(
                http,
                id,
                token,
                json!({
                    "type": 4,
                    "data": build_warnings_panel(gid, target_id, &target_label, &warns, None)
                }),
            )
            .await;
        }
        "purge" => {
            let _ = PERM_MANAGE_MESSAGES;
            if !user_can_manage_messages_interaction(state, Some(gid), interaction) {
                reply_ephemeral(http, id, token, "🔒 Kamu perlu izin **Manage Messages** atau **Administrator** untuk menghapus pesan.").await;
                return;
            }
            let Some(channel_id) = interaction
                .get("channel_id")
                .and_then(Value::as_str)
                .and_then(|s| s.parse::<u64>().ok())
            else {
                reply_ephemeral(http, id, token, "❌ Channel tidak ditemukan.").await;
                return;
            };
            let count = get_option_i64(interaction, "jumlah")
                .unwrap_or(5)
                .clamp(1, 100) as usize;
            let filter_uid = get_option_str(interaction, "user").and_then(|s| s.parse::<u64>().ok());

            let _ = send_interaction_callback(
                http,
                id,
                token,
                json!({ "type": 5, "data": { "flags": 64 } }),
            )
            .await;
            let app_id = state.application_id.read().ok().and_then(|g| *g).unwrap_or(0);
            let fetch_limit: u8 = if filter_uid.is_some() { 100 } else { count as u8 };

            let msg_text = match fetch_recent_messages(http, state, channel_id, fetch_limit, None).await {
                Ok(msgs) => {
                    let ids: Vec<u64> = msgs
                        .iter()
                        .filter(|m| {
                            filter_uid.is_none()
                                || m.pointer("/author/id")
                                    .and_then(Value::as_str)
                                    .and_then(|s| s.parse::<u64>().ok())
                                    == filter_uid
                        })
                        .filter_map(|m| m.get("id").and_then(Value::as_str)?.parse::<u64>().ok())
                        .take(count)
                        .collect();
                    match bulk_delete_messages(http, state, channel_id, &ids).await {
                        Ok((0, skipped)) if skipped > 0 => {
                            "⚠️ Tidak ada pesan yang dihapus (semuanya lebih dari 14 hari).".to_string()
                        }
                        Ok((0, _)) => "⚪ Tidak ada pesan yang cocok untuk dihapus.".to_string(),
                        Ok((deleted, skipped)) => {
                            let target_note = filter_uid
                                .map(|uid| format!(" dari <@{uid}>"))
                                .unwrap_or_default();
                            state.log(format!(
                                "[Mod] {username} purged {deleted} messages in ch={channel_id}"
                            ));
                            let old_note = if skipped > 0 {
                                format!(" *({skipped} pesan >14 hari dilewati)*")
                            } else {
                                String::new()
                            };
                            format!("🧹 Berhasil menghapus **{deleted} pesan**{target_note}.{old_note}")
                        }
                        Err(err) => err,
                    }
                }
                Err(err) => err,
            };
            let _ = edit_original_interaction(
                http,
                app_id,
                token,
                json!({ "content": msg_text, "allowed_mentions": { "parse": [] } }),
            )
            .await;
        }
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn handle_mod_component(
    http: &Client,
    state: &Arc<AppState>,
    interaction: &Value,
    id: &str,
    token: &str,
    guild_id: Option<u64>,
    username: &str,
    custom_id: &str,
) {
    let Some(gid) = guild_id else {
        return;
    };
    if !has_guild_mod_perm(state, interaction, gid, PERM_MODERATE_MEMBERS) {
        reply_ephemeral(http, id, token, "🔒 Hanya Moderator / Administrator yang boleh mengelola warn.").await;
        return;
    }

    let actor_id = interaction
        .pointer("/member/user/id")
        .or_else(|| interaction.pointer("/user/id"))
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok());

    let (action, uid_str) = custom_id
        .strip_prefix("mod:")
        .and_then(|s| s.split_once(':'))
        .unwrap_or(("", ""));
    let Ok(target_id) = uid_str.parse::<u64>() else {
        return;
    };
    if matches!(action, "popwarn" | "clearwarns") {
        if let Err(err) = validate_target_hierarchy(state, interaction, gid, actor_id, target_id, "kelola warn") {
            reply_ephemeral(http, id, token, &err).await;
            return;
        }
    }
    let target_label = format!("<@{target_id}>");

    let notice: Option<String> = match action {
        "popwarn" => {
            if let Some((removed, rem)) = moderation_tools::pop_last_warn(state, gid, target_id) {
                state.log(format!("[Mod] {username} removed warn #{} for {target_id}", removed.id));
                Some(format!(
                    "Warn #{} dihapus oleh {username} (sisa {rem} warn).",
                    removed.id
                ))
            } else {
                Some("Tidak ada warn yang tersisa.".to_string())
            }
        }
        "clearwarns" => {
            let cleared = moderation_tools::clear_warns(state, gid, target_id);
            state.log(format!("[Mod] {username} cleared {cleared} warns for {target_id}"));
            Some(format!(
                "Semua warn ({cleared}) dibersihkan oleh {username}."
            ))
        }
        "refreshwarns" => None,
        _ => return,
    };

    let warns = moderation_tools::list_warns(state, gid, target_id);
    let _ = send_interaction_callback(
        http,
        id,
        token,
        json!({
            "type": 7,
            "data": build_warnings_panel(gid, target_id, &target_label, &warns, notice.as_deref())
        }),
    )
    .await;
}
