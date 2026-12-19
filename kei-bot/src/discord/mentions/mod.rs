mod dm;
mod music_cmd;

use std::{sync::Arc, time::Duration};

use reqwest::Client;
use serde_json::{json, Value};

use crate::{
    discord::{
        admin::{handle_admin_mention, handle_owner_avatar_message},
        ai::{
            display_name_from_msg, handle_ai_freeform_mention, handle_ai_mention,
            handle_ai_non_mention, ingest_message_users,
        },
        antiphish::handle_antiphish_mention,
        games::{handle_game_channel_message, handle_game_mention},
        media_cmd::handle_media_mention,
        panels_extra::{build_info_panel, build_playlist_panel, build_settings_panel},
        rest::{
            send_channel_reply, send_channel_reply_with_file, user_can_control_message,
            verify_voice_channel,
        },
        slash_commands::reset_and_resync_commands,
        ui_embeds::{
            build_leave_reply, build_menu_hub, build_node_panel, build_voice_panel,
            MENU_BANNER_BYTES, MENU_BANNER_FILENAME,
        },
    },
    state::{format_duration, AppState, BotCommand, VoiceStatus},
};

fn extract_channel_mention(text: &str) -> Option<u64> {
    let start = text.find("<#")? + 2;
    let rest = &text[start..];
    let end = rest.find('>')?;
    rest[..end].parse::<u64>().ok()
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

    let Some(channel_id) = msg.get("channel_id").and_then(Value::as_str) else {
        return;
    };
    let channel_id_u64 = channel_id.parse::<u64>().unwrap_or(0);
    ingest_message_users(&state, channel_id_u64, &msg, bot_id);

    // Direct Message (DM) handling when guild_id is absent — reply directly without quote reference
    if msg.get("guild_id").is_none() {
        let cleaned = content
            .replace(&tag_nick, "")
            .replace(&tag_plain, "")
            .trim()
            .to_string();
        dm::handle_dm_message(&http, &state, &msg, channel_id, channel_id_u64, &cleaned).await;
        return;
    }

    let is_direct_mention = mentioned_in_text
        || (mentioned_in_list
            && !msg
                .get("referenced_message")
                .is_some_and(|v| !v.is_null()));

    if !is_direct_mention {
        if let Some(gid_u64) = msg
            .get("guild_id")
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<u64>().ok())
        {
            if handle_game_channel_message(&http, &state, &msg, gid_u64, channel_id_u64, content)
                .await
            {
                return;
            }
        }
        handle_ai_non_mention(
            &http,
            &state,
            &msg,
            channel_id,
            channel_id_u64,
            content,
            &bot_id_str,
        )
        .await;
        return;
    }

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
    let author_name = display_name_from_msg(&msg);

    let cleaned = content
        .replace(&tag_nick, "")
        .replace(&tag_plain, "")
        .trim()
        .to_string();
    let cleaned_lower = cleaned.to_ascii_lowercase();

    // 0. `@Bot ai` / `@Bot ask <prompt>` / `@Bot ai <prompt>` / `@Bot ai-reset`
    if handle_ai_mention(
        &http,
        &state,
        &msg,
        channel_id,
        channel_id_u64,
        message_id,
        author_id,
        &author_name,
        &cleaned,
        &cleaned_lower,
    )
    .await
    {
        return;
    }

    // 0b. `@Bot gif <query>` / `@Bot tenor <query>` / `@Bot pinterest <query>` / `@Bot image <query>`
    if handle_media_mention(&http, &state, channel_id, message_id, &author_name, &cleaned).await {
        return;
    }

    // 0c. `@Bot game` / `@Bot trivia` / `@Bot bom` / `@Bot tebakkata` / `@Bot tebaklagu` / `@Bot lb`
    if handle_game_mention(
        &http,
        &state,
        guild_id,
        channel_id,
        channel_id_u64,
        message_id,
        author_id,
        &cleaned_lower,
    )
    .await
    {
        return;
    }

    // 1-2. `@Bot play/search/lyrics/seek/timer/skip/back/stop/pause/queue/np`
    if music_cmd::handle_music_mention(
        &http,
        &state,
        &msg,
        guild_id,
        channel_id,
        message_id,
        author_id,
        &author_name,
        &cleaned,
        &cleaned_lower,
    )
    .await
    {
        return;
    }

    // 2b. Owner avatar shortcut (`@Bot setavatar` / `@Bot pfp`) & Admin panel shortcuts
    if handle_owner_avatar_message(
        &http,
        &state,
        channel_id,
        message_id,
        &msg,
        &author_name,
        &cleaned,
        &cleaned_lower,
    )
    .await
    {
        return;
    }
    if handle_admin_mention(
        &http,
        &state,
        guild_id,
        channel_id,
        message_id,
        &msg,
        &author_name,
        &cleaned_lower,
    )
    .await
    {
        return;
    }
    if handle_antiphish_mention(
        &http,
        &state,
        guild_id,
        channel_id,
        message_id,
        &msg,
        &author_name,
        &cleaned,
        &cleaned_lower,
    )
    .await
    {
        return;
    }

    // 3. Owner/Admin slash command reset
    if matches!(
        cleaned_lower.as_str(),
        "resetcmd" | "reset" | "sync" | "synccmd" | "resync"
    ) {
        let is_owner = crate::discord::admin::user_is_owner_or_admin_message(&state, guild_id, &msg);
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
                        "content": format!("✅ Slash command berhasil di-reset & disinkronkan ulang ({count} server). Global command lama juga sudah dibersihkan.")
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

    // 4. Direct `#voice-channel` tag
    if let Some(mentioned_ch_id) = extract_channel_mention(&cleaned) {
        if !user_can_control_message(&state, guild_id, &msg) {
            send_channel_reply(
                &http,
                &state,
                channel_id,
                message_id,
                json!({ "content": "Kamu perlu permission **Manage Channels / Move Members / Administrator** untuk memindahkan bot." }),
            )
            .await;
            return;
        }
        match verify_voice_channel(&http, &state, mentioned_ch_id).await {
            Some((ch_guild_id, kind)) if (kind == 2 || kind == 13) && ch_guild_id == guild_id => {
                state.send_cmd(BotCommand::SetTarget {
                    guild_id: ch_guild_id,
                    channel_id: mentioned_ch_id,
                });
                tokio::time::sleep(Duration::from_millis(220)).await;
                send_channel_reply(&http, &state, channel_id, message_id, build_voice_panel(&state))
                    .await;
                return;
            }
            Some((ch_guild_id, _)) if ch_guild_id != guild_id => {
                send_channel_reply(
                    &http,
                    &state,
                    channel_id,
                    message_id,
                    json!({ "content": "🔒 Channel tersebut berada di server lain." }),
                )
                .await;
                return;
            }
            Some(_) => {
                send_channel_reply(
                    &http,
                    &state,
                    channel_id,
                    message_id,
                    json!({
                        "content": format!("<#{mentioned_ch_id}> bukan Voice Channel! Tag voice channel pakai `#nama-voice` atau pilih dari dropdown `/voice`.")
                    }),
                )
                .await;
                return;
            }
            None => {
                send_channel_reply(
                    &http,
                    &state,
                    channel_id,
                    message_id,
                    json!({
                        "content": format!("Tidak bisa mengakses <#{mentioned_ch_id}>. Pastikan bot punya izin **View Channels** & **Connect**.")
                    }),
                )
                .await;
                return;
            }
        }
    }

    // 5. `@Bot join`
    if cleaned_lower == "join" {
        if !user_can_control_message(&state, guild_id, &msg) {
            send_channel_reply(
                &http,
                &state,
                channel_id,
                message_id,
                json!({ "content": "Kamu perlu permission **Manage Channels / Move Members / Administrator** untuk mengatur bot." }),
            )
            .await;
            return;
        }
        if let Some(user_ch) = author_id.and_then(|uid| state.user_voice_channel(guild_id, uid)) {
            state.send_cmd(BotCommand::SetTarget {
                guild_id,
                channel_id: user_ch,
            });
            tokio::time::sleep(Duration::from_millis(220)).await;
            send_channel_reply(&http, &state, channel_id, message_id, build_voice_panel(&state))
                .await;
        } else {
            send_channel_reply(
                &http,
                &state,
                channel_id,
                message_id,
                json!({
                    "content": format!("Kamu belum masuk ke voice channel. Masuk voice dulu lalu ketik `<@{bot_id}> join`, atau langsung tag `<@{bot_id}> #nama-voice`!")
                }),
            )
            .await;
        }
        return;
    }

    // 5b. `@Bot leave` / `@Bot dc` / `@Bot disconnect` / `@Bot keluar`
    if matches!(
        cleaned_lower.as_str(),
        "leave" | "dc" | "disconnect" | "keluar" | "out"
    ) {
        if !user_can_control_message(&state, guild_id, &msg) {
            send_channel_reply(
                &http,
                &state,
                channel_id,
                message_id,
                json!({ "content": "Kamu perlu permission **Manage Channels / Move Members / Administrator** (atau Owner bot) untuk mengeluarkan bot dari voice channel." }),
            )
            .await;
            return;
        }
        let prev_ch = state.channel_id();
        let was_active = state.target().is_some() && !state.is_paused();
        state.send_cmd(BotCommand::Leave(Some(guild_id)));
        tokio::time::sleep(Duration::from_millis(150)).await;
        send_channel_reply(
            &http,
            &state,
            channel_id,
            message_id,
            build_leave_reply(&state, prev_ch, was_active),
        )
        .await;
        return;
    }

    // 6. `@Bot help/menu/voice/node` or default Ping/Status card with quick menu buttons
    if matches!(cleaned_lower.as_str(), "help" | "list" | "menus" | "commands" | "menu") {
        let _ = send_channel_reply_with_file(
            &http,
            &state,
            channel_id,
            message_id,
            build_menu_hub(&state, 0),
            MENU_BANNER_FILENAME,
            MENU_BANNER_BYTES.to_vec(),
        )
        .await;
        return;
    }
    let payload = if matches!(cleaned_lower.as_str(), "panel" | "voice" | "ui" | "control") {
        build_voice_panel(&state)
    } else if matches!(cleaned_lower.as_str(), "node" | "nodes" | "lavalink") {
        build_node_panel(&state)
    } else if matches!(cleaned_lower.as_str(), "playlist" | "playlists" | "pl") {
        build_playlist_panel(&state)
    } else if matches!(cleaned_lower.as_str(), "settings" | "setting" | "config") {
        build_settings_panel(&state)
    } else if matches!(cleaned_lower.as_str(), "info" | "stats" | "about" | "invite") {
        build_info_panel(&state)
    } else if cleaned_lower != "ping"
        && (!cleaned.is_empty() || crate::ai_media::has_direct_discord_media(&msg))
    {
        handle_ai_freeform_mention(
            &http,
            &state,
            &msg,
            channel_id,
            channel_id_u64,
            message_id,
            author_id,
            &author_name,
            &cleaned,
        )
        .await;
        return;
    } else {
        build_ping_status_card(&state, cleaned_lower == "ping")
    };

    send_channel_reply(&http, &state, channel_id, message_id, payload).await;
}

fn build_ping_status_card(state: &AppState, is_ping: bool) -> Value {
    let bot_name = state
        .bot_username
        .read()
        .map(|s| s.clone())
        .unwrap_or_else(|_| "Bot".to_string());
    let ping_text = state
        .ping_ms()
        .map(|ms| format!("{ms} ms"))
        .unwrap_or_else(|| "measuring...".to_string());
    let uptime = format_duration(state.uptime_secs());
    let voice_ch = state
        .channel_id()
        .map(|id| format!("<#{id}>"))
        .unwrap_or_else(|| "*Belum dipilih*".to_string());
    let node_str = state
        .active_lavalink()
        .map(|s| format!("`{}`", s.name))
        .unwrap_or_else(|| "*Connecting...*".to_string());
    let status_short = match state.get_status() {
        VoiceStatus::Idle => "⚪ Standby".to_string(),
        VoiceStatus::Connected { dave_version, .. } => {
            format!("🟢 Connected (DAVE v{dave_version})")
        }
        VoiceStatus::Connecting => "🟡 Connecting...".to_string(),
        VoiceStatus::Paused => "⏸️ Paused".to_string(),
        VoiceStatus::Disconnected { .. } => "🔴 Reconnecting...".to_string(),
    };

    let title = if is_ping {
        format!("🏓 Pong! `{ping_text}`")
    } else {
        format!("👋 Halo! Ping: `{ping_text}`")
    };

    json!({
        "embeds": [{
            "title": title,
            "color": 0x5865F2u32,
            "description": format!(
                "**Status:** {status_short}\n**Channel:** {voice_ch}\n**Node:** {node_str} • **Uptime:** `{uptime}`\n\n• **`/help`** atau **`@{bot_name} menu`** — buka daftar semua menu (per halaman)\n• **`/play <judul/link>`** atau **`@{bot_name} play <judul>`** — putar YouTube / YT Music / Spotify / SoundCloud\n• **`@{bot_name} #nama-voice`** / **`@{bot_name} join`** / **`/leave`** — masuk atau keluar voice channel"
            )
        }],
        "components": [{
            "type": 1,
            "components": [
                { "type": 2, "style": 1, "label": "📖 Semua Menu", "custom_id": "menu:page:0" },
                { "type": 2, "style": 2, "label": "🎛️ Voice", "custom_id": "voice:refresh" },
                { "type": 2, "style": 2, "label": "🎵 Music", "custom_id": "mp:refresh" },
                { "type": 2, "style": 2, "label": "🌐 Node", "custom_id": "node:refresh" }
            ]
        }]
    })
}
