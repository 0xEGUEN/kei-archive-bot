use std::{sync::Arc, time::Duration};

use reqwest::Client;
use serde_json::{json, Value};

use crate::{
    discord::{
        admin::handle_admin_mention,
        panels_extra::{
            build_info_panel, build_lyrics_panel, build_playlist_panel, build_search_panel,
            build_settings_panel, build_timer_panel,
        },
        rest::{
            ensure_voice_for_play, send_channel_reply, user_can_control_message,
            verify_voice_channel,
        },
        slash_commands::reset_and_resync_commands,
        ui_embeds::{
            build_leave_reply, build_menu_hub, build_music_panel, build_node_panel,
            build_queue_embed, build_voice_panel,
        },
    },
    music,
    state::{
        format_duration, format_mm_ss, format_track_duration, parse_seek_input, AppState,
        BotCommand, MusicCommand, SleepTimerAction, VoiceStatus,
    },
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
    let is_dedicated_ai_channel = state.ai_channel_id() == Some(channel_id_u64);
    let is_reply_to_bot = msg
        .pointer("/referenced_message/author/id")
        .and_then(Value::as_str)
        == Some(bot_id_str.as_str());

    let is_direct_mention = mentioned_in_text
        || (mentioned_in_list
            && !msg
                .get("referenced_message")
                .is_some_and(|v| !v.is_null()));

    if !is_direct_mention {
        // Dedicated AI channel or direct reply to bot -> chat seamlessly if AI is active
        if (is_dedicated_ai_channel || is_reply_to_bot) && crate::ai::is_ready(&state) {
            let trimmed = content.trim();
            if trimmed.is_empty() || trimmed.starts_with("//") {
                return;
            }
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

            crate::ai::send_typing(&http, &state, channel_id).await;
            match crate::ai::chat(&http, &state, channel_id_u64, author_id, &author_name, trimmed)
                .await
            {
                Ok(reply) => {
                    let chunks = crate::ai::split_discord_chunks(&reply, 1950);
                    for (idx, chunk) in chunks.iter().enumerate() {
                        send_channel_reply(
                            &http,
                            &state,
                            channel_id,
                            if idx == 0 { message_id } else { None },
                            json!({ "content": chunk }),
                        )
                        .await;
                    }
                }
                Err(err) => {
                    let safe_err: String = err.chars().take(1900).collect();
                    send_channel_reply(
                        &http,
                        &state,
                        channel_id,
                        message_id,
                        json!({ "content": safe_err }),
                    )
                    .await;
                }
            }
        }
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

    // 0. `@Bot ask <prompt>` / `@Bot ai <prompt>` / `@Bot ai-reset`
    if matches!(cleaned_lower.as_str(), "ai-reset" | "resetai" | "clearai") {
        if matches!(crate::ai::ready_state(&state), crate::ai::AiReadyState::NoApiKey) {
            send_channel_reply(
                &http,
                &state,
                channel_id,
                message_id,
                json!({ "content": crate::ai::AI_DEV_NOTICE }),
            )
            .await;
            return;
        }
        let cleared = state.clear_ai_memory_channel(channel_id_u64);
        let msg_txt = if cleared > 0 {
            format!("🧹 Memori percakapan AI di channel ini dibersihkan (**{cleared} pesan** dihapus).")
        } else {
            "⚪ Memori percakapan AI di channel ini sudah kosong.".to_string()
        };
        send_channel_reply(&http, &state, channel_id, message_id, json!({ "content": msg_txt })).await;
        return;
    }
    if let Some(rest) = cleaned
        .strip_prefix("ask ")
        .or_else(|| cleaned.strip_prefix("Ask "))
        .or_else(|| cleaned.strip_prefix("ASK "))
        .or_else(|| cleaned.strip_prefix("ai "))
        .or_else(|| cleaned.strip_prefix("AI "))
    {
        let prompt = rest.trim();
        if crate::ai::is_ready(&state) {
            crate::ai::send_typing(&http, &state, channel_id).await;
        }
        match crate::ai::chat(&http, &state, channel_id_u64, author_id, &author_name, prompt).await {
            Ok(reply) => {
                let chunks = crate::ai::split_discord_chunks(&reply, 1950);
                for (idx, chunk) in chunks.iter().enumerate() {
                    send_channel_reply(
                        &http,
                        &state,
                        channel_id,
                        if idx == 0 { message_id } else { None },
                        json!({ "content": chunk }),
                    )
                    .await;
                }
            }
            Err(err) => {
                let safe_err: String = err.chars().take(1900).collect();
                send_channel_reply(
                    &http,
                    &state,
                    channel_id,
                    message_id,
                    json!({ "content": safe_err }),
                )
                .await;
            }
        }
        return;
    }

    // 1. `@Bot play <query>` / `@Bot p <query>`
    if let Some(rest) = cleaned
        .strip_prefix("play ")
        .or_else(|| cleaned.strip_prefix("Play "))
        .or_else(|| cleaned.strip_prefix("PLAY "))
        .or_else(|| cleaned.strip_prefix("p "))
        .or_else(|| cleaned.strip_prefix("P "))
    {
        let query = rest.trim();
        if !ensure_voice_for_play(&state, Some(guild_id), author_id) {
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

    // 1b. `@Bot search <query>` / `@Bot cari <query>`
    if let Some(rest) = cleaned
        .strip_prefix("search ")
        .or_else(|| cleaned.strip_prefix("Search "))
        .or_else(|| cleaned.strip_prefix("cari "))
        .or_else(|| cleaned.strip_prefix("Cari "))
    {
        let query = rest.trim();
        match music::lavalink::search_tracks(&http, &state, query, author_name, author_id, 5).await
        {
            Ok(tracks) => {
                let sid = state.cache_search(tracks.clone());
                send_channel_reply(
                    &http,
                    &state,
                    channel_id,
                    message_id,
                    build_search_panel(sid, query, &tracks),
                )
                .await;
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

    // 1c. `@Bot lyrics [query]` / `@Bot lirik [query]`
    if cleaned_lower == "lyrics"
        || cleaned_lower == "lirik"
        || cleaned_lower.starts_with("lyrics ")
        || cleaned_lower.starts_with("lirik ")
    {
        let manual = cleaned
            .split_once(' ')
            .map(|(_, r)| r.trim().to_string())
            .filter(|s| !s.is_empty());
        let query = match manual {
            Some(q) => q,
            None => match state.current_track() {
                Some(t) => {
                    if !t.author.is_empty() && !t.author.eq_ignore_ascii_case("Unknown Artist") {
                        format!("{} {}", t.author, t.title)
                    } else {
                        t.title
                    }
                }
                None => {
                    send_channel_reply(
                        &http,
                        &state,
                        channel_id,
                        message_id,
                        json!({ "content": "Tidak ada lagu yang sedang diputar. Ketik `/lyrics <judul>` atau `@Bot lyrics <judul>`." }),
                    )
                    .await;
                    return;
                }
            },
        };
        match music::lyrics::fetch_lyrics(&http, &query).await {
            Ok(res) => {
                let lid = state.cache_lyrics(res.clone());
                send_channel_reply(
                    &http,
                    &state,
                    channel_id,
                    message_id,
                    build_lyrics_panel(lid, &res, 0),
                )
                .await;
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

    // 1d. `@Bot seek <time>`
    if let Some(rest) = cleaned
        .strip_prefix("seek ")
        .or_else(|| cleaned.strip_prefix("Seek "))
    {
        let Some(cur) = state.current_track() else {
            send_channel_reply(
                &http,
                &state,
                channel_id,
                message_id,
                json!({ "content": "Tidak ada musik yang sedang diputar." }),
            )
            .await;
            return;
        };
        match parse_seek_input(rest) {
            Ok((is_rel, secs)) => {
                let target_secs = if is_rel {
                    let cur_s = (state.current_position_ms() / 1000) as i64;
                    let max_s = cur
                        .duration_secs
                        .map(|d| d.min(i64::MAX as u64) as i64)
                        .unwrap_or(i64::MAX);
                    cur_s.saturating_add(secs).clamp(0, max_s) as u64
                } else {
                    secs.max(0) as u64
                };
                if is_rel {
                    state.send_music(MusicCommand::SeekRelative(secs.saturating_mul(1000)));
                } else {
                    state.send_music(MusicCommand::Seek(target_secs.saturating_mul(1000)));
                }
                send_channel_reply(
                    &http,
                    &state,
                    channel_id,
                    message_id,
                    json!({ "content": format!("⏩ Lompat ke durasi **`{}`**!", format_mm_ss(target_secs)) }),
                )
                .await;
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

    // 1e. `@Bot timer [minutes]`
    if cleaned_lower == "timer" || cleaned_lower.starts_with("timer ") {
        if let Some((_, arg)) = cleaned.split_once(' ') {
            let a = arg.trim().to_ascii_lowercase();
            if !user_can_control_message(&state, guild_id, &msg) {
                send_channel_reply(
                    &http,
                    &state,
                    channel_id,
                    message_id,
                    json!({ "content": "🔒 Perlu izin Owner / Admin / Manage Channels untuk mengatur Sleep Timer." }),
                )
                .await;
                return;
            }
            if a == "cancel" || a == "off" || a == "batal" {
                state.clear_sleep_timer();
            } else if let Some(mins) = a
                .split_whitespace()
                .next()
                .and_then(|s| s.trim_end_matches('m').parse::<u64>().ok())
            {
                let act = if a.contains("stop") {
                    SleepTimerAction::StopMusic
                } else {
                    SleepTimerAction::LeaveVoice
                };
                state.set_sleep_timer(mins.clamp(1, 480), act, author_name);
            }
        }
        send_channel_reply(&http, &state, channel_id, message_id, build_timer_panel(&state)).await;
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

    // 2b. Owner/Admin panel & cache/filter reset shortcuts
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
    let payload = if matches!(cleaned_lower.as_str(), "help" | "list" | "menus" | "commands" | "menu") {
        build_menu_hub(&state, 0)
    } else if matches!(cleaned_lower.as_str(), "panel" | "voice" | "ui" | "control") {
        build_voice_panel(&state)
    } else if matches!(cleaned_lower.as_str(), "node" | "nodes" | "lavalink") {
        build_node_panel(&state)
    } else if matches!(cleaned_lower.as_str(), "playlist" | "playlists" | "pl") {
        build_playlist_panel(&state)
    } else if matches!(cleaned_lower.as_str(), "settings" | "setting" | "config") {
        build_settings_panel(&state)
    } else if matches!(cleaned_lower.as_str(), "info" | "stats" | "about" | "invite") {
        build_info_panel(&state)
    } else if !cleaned.is_empty() && cleaned_lower != "ping" {
        // Free-form chat via `@Bot <pesan>`: reply via AI if configured, otherwise show friendly in-development notice + Menu buttons
        match crate::ai::ready_state(&state) {
            crate::ai::AiReadyState::Ready => {
                crate::ai::send_typing(&http, &state, channel_id).await;
                match crate::ai::chat(
                    &http,
                    &state,
                    channel_id_u64,
                    author_id,
                    &author_name,
                    &cleaned,
                )
                .await
                {
                    Ok(reply) => {
                        let chunks = crate::ai::split_discord_chunks(&reply, 1950);
                        for (idx, chunk) in chunks.iter().enumerate() {
                            send_channel_reply(
                                &http,
                                &state,
                                channel_id,
                                if idx == 0 { message_id } else { None },
                                json!({ "content": chunk }),
                            )
                            .await;
                        }
                    }
                    Err(err) => {
                        let safe_err: String = err.chars().take(1900).collect();
                        send_channel_reply(
                            &http,
                            &state,
                            channel_id,
                            message_id,
                            json!({ "content": safe_err }),
                        )
                        .await;
                    }
                }
                return;
            }
            crate::ai::AiReadyState::NoApiKey | crate::ai::AiReadyState::Disabled => {
                let notice = if matches!(
                    crate::ai::ready_state(&state),
                    crate::ai::AiReadyState::NoApiKey
                ) {
                    crate::ai::AI_DEV_NOTICE
                } else {
                    crate::ai::AI_DISABLED_NOTICE
                };
                json!({
                    "embeds": [{
                        "title": "🤖 AI Chat",
                        "color": 0xF1C40Fu32,
                        "description": format!("{notice}\n\nKlik tombol di bawah jika kamu ingin membuka menu Voice / Music Bot.")
                    }],
                    "components": [{
                        "type": 1,
                        "components": [
                            { "type": 2, "style": 1, "label": "📖 Semua Menu", "custom_id": "menu:page:0" },
                            { "type": 2, "style": 2, "label": "🎛️ Voice", "custom_id": "voice:refresh" },
                            { "type": 2, "style": 2, "label": "🎵 Music", "custom_id": "mp:refresh" }
                        ]
                    }]
                })
            }
        }
    } else {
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
                        "**Status:** {status_short}\n**Channel:** {voice_ch}\n**Node:** {node_str} • **Uptime:** `{uptime}`\n\n• **`/help`** atau **`@{bot_name} menu`** — buka daftar semua menu (per halaman)\n• **`/play <judul/link>`** atau **`@{bot_name} play <judul>`** — putar YouTube / YT Music / Spotify / SoundCloud\n• **`@{bot_name} #nama-voice`** / **`@{bot_name} join`** / **`/leave`** — masuk atau keluar voice channel"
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
                            "label": "📖 Semua Menu",
                            "custom_id": "menu:page:0"
                        },
                        {
                            "type": 2,
                            "style": 2,
                            "label": "🎛️ Voice",
                            "custom_id": "voice:refresh"
                        },
                        {
                            "type": 2,
                            "style": 2,
                            "label": "🎵 Music",
                            "custom_id": "mp:refresh"
                        },
                        {
                            "type": 2,
                            "style": 2,
                            "label": "🌐 Node",
                            "custom_id": "node:refresh"
                        }
                    ]
                }
            ]
        })
    };

    send_channel_reply(&http, &state, channel_id, message_id, payload).await;
}
