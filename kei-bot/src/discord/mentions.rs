use std::{sync::Arc, time::Duration};

use reqwest::Client;
use serde_json::{json, Value};

use crate::{
    discord::{
        rest::{
            ensure_voice_for_play, send_channel_reply, user_can_control_message,
            verify_voice_channel,
        },
        slash_commands::reset_and_resync_commands,
        ui_embeds::{build_music_panel, build_queue_embed, build_voice_panel},
    },
    music,
    state::{format_duration, format_track_duration, AppState, BotCommand, MusicCommand, VoiceStatus},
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

    // 1. `@Bot play <query>` / `@Bot p <query>`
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

    // 2. Music quick commands
    match cleaned_lower.as_str() {
        "skip" | "s" => {
            state.send_music(MusicCommand::Skip);
            send_channel_reply(&http, &state, channel_id, message_id, json!({ "content": "⏭️ Lagu dilewati." })).await;
            return;
        }
        "back" | "prev" => {
            state.send_music(MusicCommand::Back);
            send_channel_reply(&http, &state, channel_id, message_id, json!({ "content": "⏮️ Memutar lagu sebelumnya." })).await;
            return;
        }
        "stop" => {
            state.send_music(MusicCommand::Stop);
            send_channel_reply(&http, &state, channel_id, message_id, json!({ "content": "⏹️ Musik dihentikan dan antrean dikosongkan." })).await;
            return;
        }
        "pause" | "resume" => {
            state.send_music(MusicCommand::TogglePause);
            send_channel_reply(&http, &state, channel_id, message_id, json!({ "content": "⏯️ Status pause/resume musik diubah." })).await;
            return;
        }
        "queue" | "q" => {
            send_channel_reply(&http, &state, channel_id, message_id, build_queue_embed(&state)).await;
            return;
        }
        "np" | "music" => {
            if let Some((ch, mid)) =
                send_channel_reply(&http, &state, channel_id, message_id, build_music_panel(&state)).await
            {
                state.set_music_panel_target(ch, mid);
            }
            return;
        }
        _ => {}
    }

    // 3. Owner/Admin slash command reset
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
            Some((ch_guild_id, kind)) if kind == 2 || kind == 13 => {
                state.send_cmd(BotCommand::SetTarget {
                    guild_id: ch_guild_id,
                    channel_id: mentioned_ch_id,
                });
                tokio::time::sleep(Duration::from_millis(220)).await;
                send_channel_reply(&http, &state, channel_id, message_id, build_voice_panel(&state))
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

    // 6. `@Bot menu` or default Ping/Status card
    let payload = if matches!(
        cleaned_lower.as_str(),
        "menu" | "panel" | "voice" | "ui" | "control"
    ) {
        build_voice_panel(&state)
    } else {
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
                        "**Status:** {status_short}\n**Channel:** {voice_ch}\n**Uptime:** `{uptime}`\n\n• **`/voice`** atau **`<@{bot_id}> menu`** — buka panel kontrol\n• **`/play <judul/link>`** atau **`<@{bot_id}> play <judul>`** — putar YouTube / YT Music / Spotify\n• **`<@{bot_id}> #nama-voice`** / **`<@{bot_id}> join`** — pindah voice channel"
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
