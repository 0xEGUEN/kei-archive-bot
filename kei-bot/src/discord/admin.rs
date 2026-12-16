use std::{sync::Arc, time::Duration};

use reqwest::Client;
use serde_json::{json, Value};

use crate::{
    admin_tools::{self, format_filter_label, DEFAULT_RESET_VOLUME},
    ai_media,
    discord::{
        rest::{
            edit_original_interaction, send_channel_reply, send_interaction_callback,
            update_bot_avatar, user_is_owner_or_admin,
        },
        slash_commands::reset_and_resync_commands,
        ui_embeds::bot_author,
    },
    state::AppState,
};

const ADMIN_PERMISSION_BIT: u64 = 1 << 3;

pub fn build_admin_panel(state: &AppState, notice: Option<&str>) -> Value {
    let snap = admin_tools::maintenance_snapshot(state);
    let filter_label = format_filter_label(&snap.audio_filter);
    let node_name = state
        .active_lavalink()
        .map(|s| format!("`{}`", s.name))
        .unwrap_or_else(|| "*Connecting...*".to_string());
    let voice_mode = if state.auto_leave_empty() {
        "Auto-Leave"
    } else {
        "24/7 Always-On"
    };

    let base_desc = "Panel khusus **Owner Bot / Server Administrator** untuk membersihkan cache memori dan mereset filter audio & volume ke default.";
    let (description, color) = match notice {
        Some(msg) => (format!("✅ **{msg}**\n\n{base_desc}"), 0x2ECC71u32),
        None => (base_desc.to_string(), 0xED4245u32),
    };

    json!({
        "embeds": [{
            "author": bot_author(state, "ADMIN & MAINTENANCE"),
            "title": "🛡️ Admin Panel — Cache, Filter & Audio",
            "color": color,
            "description": description,
            "fields": [
                {
                    "name": "🗄️ Cache Memori",
                    "value": format!(
                        "Search: `{}` • Lyrics: `{}`\nRiwayat Lagu: `{}`",
                        snap.search_cache_count, snap.lyrics_cache_count, snap.history_count
                    ),
                    "inline": true
                },
                {
                    "name": "🎛️ Filter & Volume",
                    "value": format!("Filter: `{filter_label}`\nVolume: `{}%`", snap.volume),
                    "inline": true
                },
                {
                    "name": "🛰️ Node & Mode",
                    "value": format!("Node: {node_name}\nMode: `{voice_mode}`"),
                    "inline": true
                }
            ],
            "footer": { "text": "Khusus Owner Bot / Server Administrator • /admin" }
        }],
        "components": [
            {
                "type": 1,
                "components": [
                    {
                        "type": 2,
                        "style": 1,
                        "label": "🧹 Reset Cache & Filter",
                        "custom_id": "admin:reset_all"
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": "🗄️ Clear Cache",
                        "custom_id": "admin:clear_cache"
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": "🎛️ Reset Filter",
                        "custom_id": "admin:reset_filter"
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": "🔊 Vol 100%",
                        "custom_id": "admin:reset_volume"
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": "🗑️ Clear History",
                        "custom_id": "admin:clear_history"
                    }
                ]
            },
            {
                "type": 1,
                "components": [
                    {
                        "type": 2,
                        "style": 2,
                        "label": "🔄 Sync Commands",
                        "custom_id": "admin:resync"
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": "⚙️ Settings",
                        "custom_id": "set:refresh"
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": "🌐 Node",
                        "custom_id": "node:refresh"
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": "🔃 Refresh",
                        "custom_id": "admin:refresh"
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": "📖 Menu",
                        "custom_id": "menu:page:0"
                    }
                ]
            }
        ]
    })
}

pub async fn handle_admin_slash(
    http: &Client,
    state: &Arc<AppState>,
    interaction: &Value,
    id: &str,
    token: &str,
) {
    if !user_is_owner_or_admin(state, interaction) {
        let _ = send_interaction_callback(
            http,
            id,
            token,
            json!({
                "type": 4,
                "data": {
                    "content": "🔒 Menu `/admin` khusus untuk Owner Bot (`OWNER_ID`) / Server Administrator.",
                    "flags": 64
                }
            }),
        )
        .await;
        return;
    }

    let payload = json!({
        "type": 4,
        "data": build_admin_panel(state, None)
    });
    if let Err(err) = send_interaction_callback(http, id, token, payload).await {
        state.log_err(format!("[Discord UI] {err}"));
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn handle_admin_component(
    http: &Client,
    state: &Arc<AppState>,
    interaction: &Value,
    id: &str,
    token: &str,
    guild_id: Option<u64>,
    username: &str,
    custom_id: &str,
) {
    if !user_is_owner_or_admin(state, interaction) {
        let _ = send_interaction_callback(
            http,
            id,
            token,
            json!({
                "type": 4,
                "data": {
                    "content": "🔒 Hanya Owner Bot / Server Administrator yang boleh menggunakan menu Admin.",
                    "flags": 64
                }
            }),
        )
        .await;
        return;
    }

    let actor = format!("Discord:{username}");
    let notice: Option<String> = match custom_id {
        "admin:reset_all" => {
            let summary = admin_tools::reset_cache_and_filter(state, &actor);
            tokio::time::sleep(Duration::from_millis(120)).await;
            Some(format!(
                "Reset selesai! Cache dibersihkan (Search: {}, Lyrics: {}), Filter: {} → Normal, Volume: {}% → {}%.",
                summary.cleared_search,
                summary.cleared_lyrics,
                format_filter_label(&summary.previous_filter),
                summary.previous_volume,
                DEFAULT_RESET_VOLUME
            ))
        }
        "admin:clear_cache" => {
            let (search_n, lyrics_n) = admin_tools::clear_memory_caches(state, &actor);
            Some(format!(
                "Cache memori dibersihkan (Search: {search_n} entri, Lyrics: {lyrics_n} entri)."
            ))
        }
        "admin:reset_filter" => {
            let prev = admin_tools::reset_audio_filter(state, &actor);
            tokio::time::sleep(Duration::from_millis(120)).await;
            Some(format!(
                "Filter audio direset ({} → Normal).",
                format_filter_label(&prev)
            ))
        }
        "admin:reset_volume" => {
            let prev = admin_tools::reset_audio_volume(state, &actor);
            tokio::time::sleep(Duration::from_millis(120)).await;
            Some(format!(
                "Volume direset ke default ({prev}% → {DEFAULT_RESET_VOLUME}%)."
            ))
        }
        "admin:clear_history" => {
            let cleared = admin_tools::clear_music_history(state, &actor);
            Some(format!("Riwayat lagu dibersihkan ({cleared} lagu dihapus)."))
        }
        "admin:resync" => {
            let http_c = http.clone();
            let st_c = Arc::clone(state);
            tokio::spawn(async move {
                let _ = reset_and_resync_commands(&http_c, &st_c, guild_id).await;
            });
            Some("Slash command sedang di-sync ulang di server ini!".to_string())
        }
        "admin:refresh" => None,
        _ => return,
    };

    let payload = json!({
        "type": 7,
        "data": build_admin_panel(state, notice.as_deref())
    });
    if let Err(err) = send_interaction_callback(http, id, token, payload).await {
        state.log_err(format!("[Discord UI] {err}"));
    }
}

pub fn user_is_owner_or_admin_message(state: &AppState, guild_id: u64, msg: &Value) -> bool {
    let author_id = msg
        .pointer("/author/id")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok());

    if state.is_bot_owner(author_id) {
        return true;
    }

    if state.config.owner_id.is_some() {
        return false;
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

    (effective_perms & ADMIN_PERMISSION_BIT) != 0
}

#[allow(clippy::too_many_arguments)]
pub async fn handle_admin_mention(
    http: &Client,
    state: &Arc<AppState>,
    guild_id: u64,
    channel_id: &str,
    message_id: Option<&str>,
    msg: &Value,
    author_name: &str,
    cleaned_lower: &str,
) -> bool {
    let is_admin_trigger = matches!(
        cleaned_lower,
        "admin" | "adminpanel" | "resetcache" | "clearcache" | "resetfilter" | "resetall"
    );
    if !is_admin_trigger {
        return false;
    }

    if !user_is_owner_or_admin_message(state, guild_id, msg) {
        send_channel_reply(
            http,
            state,
            channel_id,
            message_id,
            json!({
                "content": "🔒 Perintah admin khusus untuk Owner Bot (`OWNER_ID`) / Server Administrator."
            }),
        )
        .await;
        return true;
    }

    let actor = format!("Discord:{author_name}");
    let notice: Option<String> = match cleaned_lower {
        "resetcache" | "clearcache" => {
            let (s, l) = admin_tools::clear_memory_caches(state, &actor);
            Some(format!(
                "Cache memori dibersihkan (Search: {s} entri, Lyrics: {l} entri)."
            ))
        }
        "resetfilter" => {
            let prev = admin_tools::reset_audio_filter(state, &actor);
            Some(format!(
                "Filter audio direset ({} → Normal).",
                format_filter_label(&prev)
            ))
        }
        "resetall" => {
            let summary = admin_tools::reset_cache_and_filter(state, &actor);
            Some(format!(
                "Reset selesai! Cache dibersihkan (Search: {}, Lyrics: {}), Filter → Normal, Volume → {}%.",
                summary.cleared_search, summary.cleared_lyrics, DEFAULT_RESET_VOLUME
            ))
        }
        _ => None,
    };

    send_channel_reply(
        http,
        state,
        channel_id,
        message_id,
        build_admin_panel(state, notice.as_deref()),
    )
    .await;
    true
}

pub async fn handle_setavatar_slash(
    http: &Client,
    state: &Arc<AppState>,
    interaction: &Value,
    id: &str,
    token: &str,
    user_id: Option<u64>,
    username: &str,
) {
    if !state.is_bot_owner(user_id) {
        let _ = send_interaction_callback(
            http,
            id,
            token,
            json!({
                "type": 4,
                "data": {
                    "content": "🔒 Perintah `/setavatar` khusus hanya untuk **Owner Bot**.",
                    "flags": 64
                }
            }),
        )
        .await;
        return;
    }

    let options = interaction.pointer("/data/options").and_then(Value::as_array);
    let get_opt = |opt_name: &str| -> Option<&Value> {
        options?.iter().find(|o| o.get("name").and_then(Value::as_str) == Some(opt_name))
    };

    let reset = get_opt("reset")
        .and_then(|o| o.get("value"))
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let att_url = get_opt("gambar")
        .and_then(|o| o.get("value"))
        .and_then(Value::as_str)
        .and_then(|att_id| {
            let p = format!("/data/resolved/attachments/{att_id}/url");
            interaction.pointer(&p).and_then(Value::as_str)
        })
        .map(String::from);

    let url_opt = get_opt("url")
        .and_then(|o| o.get("value"))
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    if !reset && att_url.is_none() && url_opt.is_none() {
        let _ = send_interaction_callback(
            http,
            id,
            token,
            json!({
                "type": 4,
                "data": {
                    "content": "⚠️ Pilih salah satu opsi: upload file **`gambar`** (PNG/JPG/GIF), isi **`url`**, atau set **`reset: True`**.",
                    "flags": 64
                }
            }),
        )
        .await;
        return;
    }

    let _ = send_interaction_callback(
        http,
        id,
        token,
        json!({ "type": 5, "data": { "flags": 64 } }),
    )
    .await;
    let app_id = state.application_id.read().ok().and_then(|g| *g).unwrap_or(0);

    let payload = if reset {
        match update_bot_avatar(http, state, None).await {
            Ok(_) => {
                state.log(format!("[Owner] {username} reset bot avatar to default."));
                json!({ "content": "✅ Foto profil bot berhasil direset ke avatar default Discord." })
            }
            Err(err) => json!({ "content": err }),
        }
    } else {
        let img_url = att_url.or(url_opt).unwrap_or_default();
        match ai_media::fetch_avatar_data_uri(&img_url).await {
            Ok(data_uri) => match update_bot_avatar(http, state, Some(&data_uri)).await {
                Ok(new_url) => {
                    state.log(format!("[Owner] {username} updated bot avatar."));
                    let mut embed = json!({
                        "title": "✅ Foto Profil Bot Diperbarui",
                        "color": 0x2ECC71u32,
                        "description": "Avatar bot berhasil diganti! *(Di beberapa perangkat Discord, cache gambar perlu beberapa detik untuk ikut berubah.)*"
                    });
                    if let Some(u) = new_url {
                        embed["thumbnail"] = json!({ "url": u });
                    }
                    json!({ "embeds": [embed] })
                }
                Err(err) => json!({ "content": err }),
            },
            Err(err) => json!({ "content": err }),
        }
    };

    let _ = edit_original_interaction(http, app_id, token, payload).await;
}

#[allow(clippy::too_many_arguments)]
pub async fn handle_owner_avatar_message(
    http: &Client,
    state: &Arc<AppState>,
    channel_id: &str,
    message_id: Option<&str>,
    msg: &Value,
    author_name: &str,
    cleaned: &str,
    cleaned_lower: &str,
) -> bool {
    let rest = if cleaned_lower == "setavatar" || cleaned_lower == "pfp" {
        ""
    } else if let Some(r) = cleaned_lower
        .strip_prefix("setavatar ")
        .or_else(|| cleaned_lower.strip_prefix("pfp "))
    {
        let offset = cleaned.len().saturating_sub(r.len());
        cleaned.get(offset..).unwrap_or("").trim()
    } else {
        return false;
    };

    let author_id = msg
        .pointer("/author/id")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok());
    if !state.is_bot_owner(author_id) {
        send_channel_reply(
            http,
            state,
            channel_id,
            message_id,
            json!({ "content": "🔒 Perintah ganti foto profil khusus untuk **Owner Bot**." }),
        )
        .await;
        return true;
    }

    if matches!(
        rest.to_ascii_lowercase().as_str(),
        "reset" | "default" | "clear" | "hapus"
    ) {
        let payload = match update_bot_avatar(http, state, None).await {
            Ok(_) => {
                state.log(format!("[Owner] {author_name} reset bot avatar to default."));
                json!({ "content": "✅ Foto profil bot berhasil direset ke default." })
            }
            Err(err) => json!({ "content": err }),
        };
        send_channel_reply(http, state, channel_id, message_id, payload).await;
        return true;
    }

    let first_url = |m: &Value| -> Option<String> {
        m.get("attachments")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .and_then(|a| a.get("url").and_then(Value::as_str))
            .map(String::from)
    };
    let trimmed_rest = rest.trim_matches(|c| c == '<' || c == '>');
    let img_url = if trimmed_rest.starts_with("http://") || trimmed_rest.starts_with("https://") {
        Some(
            trimmed_rest
                .split_whitespace()
                .next()
                .unwrap_or(trimmed_rest)
                .to_string(),
        )
    } else {
        first_url(msg).or_else(|| msg.get("referenced_message").and_then(first_url))
    };

    let Some(target_url) = img_url else {
        send_channel_reply(
            http,
            state,
            channel_id,
            message_id,
            json!({
                "content": "⚠️ Lampirkan gambar (PNG/JPG/GIF), kirim link `https://...`, atau ketik `setavatar reset` (atau pakai `/setavatar`)."
            }),
        )
        .await;
        return true;
    };

    let payload = match ai_media::fetch_avatar_data_uri(&target_url).await {
        Ok(data_uri) => match update_bot_avatar(http, state, Some(&data_uri)).await {
            Ok(new_url) => {
                state.log(format!("[Owner] {author_name} updated bot avatar."));
                let mut embed = json!({
                    "title": "✅ Foto Profil Bot Diperbarui",
                    "color": 0x2ECC71u32,
                    "description": "Avatar bot berhasil diganti!"
                });
                if let Some(u) = new_url {
                    embed["thumbnail"] = json!({ "url": u });
                }
                json!({ "embeds": [embed] })
            }
            Err(err) => json!({ "content": err }),
        },
        Err(err) => json!({ "content": err }),
    };

    send_channel_reply(http, state, channel_id, message_id, payload).await;
    true
}
