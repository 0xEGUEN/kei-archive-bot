use std::{sync::Arc, time::Duration};

use reqwest::Client;
use serde_json::{json, Value};

use crate::{
    config::{activity_type_label, parse_activity_type, LavalinkNodeConfig, PresenceConfig},
    discord::{
        admin::{handle_admin_component, handle_admin_slash},
        panels_extra::{
            build_info_panel, build_lyrics_panel, build_playlist_panel, build_save_playlist_modal,
            build_search_panel, build_settings_panel, build_timer_panel,
        },
        rest::{
            edit_original_interaction, ensure_voice_for_play, send_interaction_callback,
            user_can_control_interaction, user_is_owner_or_admin,
        },
        slash_commands::reset_and_resync_commands,
        ui_embeds::{
            build_add_node_modal, build_leave_reply, build_menu_hub, build_music_panel,
            build_node_panel, build_queue_embed, build_voice_panel,
        },
    },
    music,
    state::{
        format_mm_ss, format_track_duration, parse_seek_input, AppState, BotCommand, MusicCommand,
        SleepTimerAction,
    },
};

pub async fn handle_interaction(http: Client, state: Arc<AppState>, interaction: Value) {
    let Some(id) = interaction.get("id").and_then(Value::as_str) else {
        return;
    };
    let Some(token) = interaction.get("token").and_then(Value::as_str) else {
        return;
    };
    let kind = interaction.get("type").and_then(Value::as_u64).unwrap_or(0);
    let guild_id = interaction
        .get("guild_id")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok());
    let user_id = interaction
        .pointer("/member/user/id")
        .or_else(|| interaction.pointer("/user/id"))
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok());
    let username = interaction
        .pointer("/member/user/username")
        .or_else(|| interaction.pointer("/user/username"))
        .and_then(Value::as_str)
        .unwrap_or("User")
        .to_string();

    match kind {
        2 => {
            handle_slash_command(&http, &state, &interaction, id, token, guild_id, user_id, username)
                .await;
        }
        3 => {
            handle_component(&http, &state, &interaction, id, token, guild_id, user_id, username)
                .await;
        }
        5 => {
            handle_modal_submit(&http, &state, &interaction, id, token, username).await;
        }
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_slash_command(
    http: &Client,
    state: &Arc<AppState>,
    interaction: &Value,
    id: &str,
    token: &str,
    guild_id: Option<u64>,
    user_id: Option<u64>,
    username: String,
) {
    let name = interaction
        .pointer("/data/name")
        .and_then(Value::as_str)
        .unwrap_or("");

    match name {
        "voice" => {
            let payload = json!({
                "type": 4,
                "data": build_voice_panel(state)
            });
            if let Err(err) = send_interaction_callback(http, id, token, payload).await {
                state.log_err(format!("[Discord UI] {err}"));
            }
        }
        "leave" => {
            if !user_can_control_interaction(state, interaction) {
                let _ = send_interaction_callback(
                    http,
                    id,
                    token,
                    json!({
                        "type": 4,
                        "data": {
                            "content": "Kamu perlu permission **Manage Channels / Move Members / Administrator** (atau Owner bot) untuk mengeluarkan bot dari voice channel.",
                            "flags": 64
                        }
                    }),
                )
                .await;
                return;
            }
            let prev_ch = state.channel_id();
            let was_active = state.target().is_some() && !state.is_paused();
            state.send_cmd(BotCommand::Leave(guild_id));
            tokio::time::sleep(Duration::from_millis(120)).await;
            let payload = json!({
                "type": 4,
                "data": build_leave_reply(state, prev_ch, was_active)
            });
            if let Err(err) = send_interaction_callback(http, id, token, payload).await {
                state.log_err(format!("[Discord UI] {err}"));
            }
        }
        "play" => {
            let query = interaction
                .pointer("/data/options/0/value")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();

            if let Err(err) = send_interaction_callback(http, id, token, json!({ "type": 5 })).await
            {
                state.log_err(format!("[Discord UI] {err}"));
                return;
            }

            let voice_ready = ensure_voice_for_play(state, guild_id, user_id);
            let app_id = state.application_id.read().ok().and_then(|g| *g).unwrap_or(0);

            if !voice_ready {
                edit_original_interaction(
                    http,
                    app_id,
                    token,
                    json!({
                        "content": "Bot belum berada di voice channel. Masuk ke voice channel dulu lalu jalankan `/play`, atau pilih channel lewat `/voice`."
                    }),
                )
                .await;
                return;
            }

            match music::resolve_input(http, state, &query, username, user_id).await {
                Ok(music::ResolvedInput::Single(track)) => {
                    let title = track.title.clone();
                    let url = track.webpage_url.clone();
                    let dur = format_track_duration(track.duration_secs);
                    let was_playing = state.current_track().is_some();
                    let pos = state.queue_snapshot().len() + 1;

                    state.send_music(MusicCommand::Enqueue(track));

                    if was_playing {
                        edit_original_interaction(
                            http,
                            app_id,
                            token,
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
                        if let Some((ch_id, msg_id)) = edit_original_interaction(
                            http,
                            app_id,
                            token,
                            build_music_panel(state),
                        )
                        .await
                        {
                            state.set_music_panel_target(ch_id, msg_id);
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
                        edit_original_interaction(
                            http,
                            app_id,
                            token,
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
                        if let Some((ch_id, msg_id)) = edit_original_interaction(
                            http,
                            app_id,
                            token,
                            build_music_panel(state),
                        )
                        .await
                        {
                            state.set_music_panel_target(ch_id, msg_id);
                        }
                    }
                }
                Err(err) => {
                    edit_original_interaction(
                        http,
                        app_id,
                        token,
                        json!({ "content": format!("❌ {err}") }),
                    )
                    .await;
                }
            }
        }
        "skip" => {
            state.send_music(MusicCommand::Skip);
            let _ = send_interaction_callback(
                http,
                id,
                token,
                json!({ "type": 4, "data": { "content": "⏭️ Lagu dilewati." } }),
            )
            .await;
        }
        "stop" => {
            state.send_music(MusicCommand::Stop);
            let _ = send_interaction_callback(
                http,
                id,
                token,
                json!({
                    "type": 4,
                    "data": { "content": "⏹️ Musik dihentikan dan antrean dikosongkan (bot tetap stay di voice)." }
                }),
            )
            .await;
        }
        "queue" => {
            let _ = send_interaction_callback(
                http,
                id,
                token,
                json!({ "type": 4, "data": build_queue_embed(state) }),
            )
            .await;
        }
        "status" => {
            if !user_is_owner_or_admin(state, interaction) {
                let _ = send_interaction_callback(
                    http,
                    id,
                    token,
                    json!({
                        "type": 4,
                        "data": {
                            "content": "🔒 Hanya Owner bot (`OWNER_ID`) / Administrator yang boleh mengubah status bot.",
                            "flags": 64
                        }
                    }),
                )
                .await;
                return;
            }

            let current = state.get_presence();
            let mut new_text = current.activity_text;
            let mut new_type = current.activity_type;
            let mut new_online = current.online_status;

            if let Some(opts) = interaction.pointer("/data/options").and_then(Value::as_array) {
                for opt in opts {
                    let opt_name = opt.get("name").and_then(Value::as_str).unwrap_or("");
                    let opt_val = opt.get("value").and_then(Value::as_str).unwrap_or("");
                    match opt_name {
                        "text" => new_text = opt_val.trim().to_string(),
                        "type" => new_type = parse_activity_type(opt_val),
                        "online" if matches!(opt_val, "online" | "idle" | "dnd" | "invisible") => {
                            new_online = opt_val.to_string();
                        }
                        _ => {}
                    }
                }
            }

            state.send_cmd(BotCommand::UpdatePresence(PresenceConfig {
                online_status: new_online.clone(),
                activity_type: new_type,
                activity_text: new_text.clone(),
            }));

            let label = activity_type_label(new_type);
            let _ = send_interaction_callback(
                http,
                id,
                token,
                json!({
                    "type": 4,
                    "data": {
                        "content": format!("✅ Status bot diubah menjadi: **{label} `{new_text}`** (`{new_online}`)."),
                        "flags": 64
                    }
                }),
            )
            .await;
        }
        "node" => {
            let payload = json!({ "type": 4, "data": build_node_panel(state) });
            let _ = send_interaction_callback(http, id, token, payload).await;
        }
        "help" => {
            let payload = json!({ "type": 4, "data": build_menu_hub(state, 0) });
            let _ = send_interaction_callback(http, id, token, payload).await;
        }
        "info" => {
            let payload = json!({ "type": 4, "data": build_info_panel(state) });
            let _ = send_interaction_callback(http, id, token, payload).await;
        }
        "settings" => {
            let payload = json!({ "type": 4, "data": build_settings_panel(state) });
            let _ = send_interaction_callback(http, id, token, payload).await;
        }
        "admin" => {
            handle_admin_slash(http, state, interaction, id, token).await;
        }
        "search" => {
            let query = interaction
                .pointer("/data/options/0/value")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();

            if send_interaction_callback(http, id, token, json!({ "type": 5 }))
                .await
                .is_err()
            {
                return;
            }
            let app_id = state.application_id.read().ok().and_then(|g| *g).unwrap_or(0);
            match music::lavalink::search_tracks(http, state, &query, username, user_id, 5).await {
                Ok(tracks) => {
                    let search_id = state.cache_search(tracks.clone());
                    edit_original_interaction(
                        http,
                        app_id,
                        token,
                        build_search_panel(search_id, &query, &tracks),
                    )
                    .await;
                }
                Err(err) => {
                    edit_original_interaction(
                        http,
                        app_id,
                        token,
                        json!({ "content": format!("❌ {err}") }),
                    )
                    .await;
                }
            }
        }
        "lyrics" => {
            let opt_query = interaction
                .pointer("/data/options/0/value")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());

            let query = match opt_query {
                Some(q) => q,
                None => match state.current_track() {
                    Some(t) => {
                        if !t.author.is_empty() && !t.author.eq_ignore_ascii_case("Unknown Artist")
                        {
                            format!("{} {}", t.author, t.title)
                        } else {
                            t.title
                        }
                    }
                    None => {
                        let _ = send_interaction_callback(
                            http,
                            id,
                            token,
                            json!({
                                "type": 4,
                                "data": {
                                    "content": "Tidak ada lagu yang sedang diputar. Ketik `/lyrics query:<judul lagu>` untuk mencari lirik.",
                                    "flags": 64
                                }
                            }),
                        )
                        .await;
                        return;
                    }
                },
            };

            if send_interaction_callback(http, id, token, json!({ "type": 5 }))
                .await
                .is_err()
            {
                return;
            }
            let app_id = state.application_id.read().ok().and_then(|g| *g).unwrap_or(0);
            match music::lyrics::fetch_lyrics(http, &query).await {
                Ok(res) => {
                    let lid = state.cache_lyrics(res.clone());
                    edit_original_interaction(http, app_id, token, build_lyrics_panel(lid, &res, 0))
                        .await;
                }
                Err(err) => {
                    edit_original_interaction(
                        http,
                        app_id,
                        token,
                        json!({ "content": format!("❌ {err}") }),
                    )
                    .await;
                }
            }
        }
        "seek" => {
            let raw_time = interaction
                .pointer("/data/options/0/value")
                .and_then(Value::as_str)
                .unwrap_or("");
            let Some(cur) = state.current_track() else {
                let _ = send_interaction_callback(
                    http,
                    id,
                    token,
                    json!({
                        "type": 4,
                        "data": { "content": "Tidak ada musik yang sedang diputar untuk di-seek.", "flags": 64 }
                    }),
                )
                .await;
                return;
            };
            match parse_seek_input(raw_time) {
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
                    let _ = send_interaction_callback(
                        http,
                        id,
                        token,
                        json!({
                            "type": 4,
                            "data": { "content": format!("⏩ Lompat ke durasi **`{}`**!", format_mm_ss(target_secs)) }
                        }),
                    )
                    .await;
                }
                Err(err) => {
                    let _ = send_interaction_callback(
                        http,
                        id,
                        token,
                        json!({
                            "type": 4,
                            "data": { "content": format!("❌ {err}"), "flags": 64 }
                        }),
                    )
                    .await;
                }
            }
        }
        "playlist" => {
            let mut action = "list".to_string();
            let mut pl_name = String::new();
            if let Some(opts) = interaction.pointer("/data/options").and_then(Value::as_array) {
                for opt in opts {
                    let k = opt.get("name").and_then(Value::as_str).unwrap_or("");
                    let v = opt.get("value").and_then(Value::as_str).unwrap_or("");
                    match k {
                        "action" => action = v.to_string(),
                        "name" => pl_name = v.trim().to_string(),
                        _ => {}
                    }
                }
            }
            match action.as_str() {
                "save" => {
                    if state.get_playlist_by_name(&pl_name).is_some()
                        && !user_can_control_interaction(state, interaction)
                    {
                        let _ = send_interaction_callback(
                            http,
                            id,
                            token,
                            json!({
                                "type": 4,
                                "data": { "content": "🔒 Playlist dengan nama tersebut sudah ada. Hanya Owner / Admin / Manage Channels yang boleh menimpanya.", "flags": 64 }
                            }),
                        )
                        .await;
                        return;
                    }
                    match state.save_current_playlist(&pl_name, username) {
                        Ok((saved_name, count)) => {
                            let _ = send_interaction_callback(
                                http,
                                id,
                                token,
                                json!({
                                    "type": 4,
                                    "data": { "content": format!("💾 Playlist **`{saved_name}`** berhasil disimpan (**{count} lagu**)! Pakai `/playlist` untuk memutarnya kapan saja.") }
                                }),
                            )
                            .await;
                        }
                        Err(err) => {
                            let _ = send_interaction_callback(
                                http,
                                id,
                                token,
                                json!({ "type": 4, "data": { "content": format!("❌ {err}"), "flags": 64 } }),
                            )
                            .await;
                        }
                    }
                }
                "load" => {
                    let Some(pl) = state.get_playlist_by_name(&pl_name) else {
                        let _ = send_interaction_callback(
                            http,
                            id,
                            token,
                            json!({
                                "type": 4,
                                "data": { "content": format!("❌ Playlist `{pl_name}` tidak ditemukan. Cek daftar lewat `/playlist`."), "flags": 64 }
                            }),
                        )
                        .await;
                        return;
                    };
                    if !ensure_voice_for_play(state, guild_id, user_id) {
                        let _ = send_interaction_callback(
                            http,
                            id,
                            token,
                            json!({
                                "type": 4,
                                "data": { "content": "Masuk voice channel dulu atau pilih channel lewat `/voice` sebelum memuat playlist.", "flags": 64 }
                            }),
                        )
                        .await;
                        return;
                    }
                    let count = pl.tracks.len();
                    for t in &pl.tracks {
                        state.send_music(MusicCommand::Enqueue(
                            t.to_runtime_track(username.clone(), user_id),
                        ));
                    }
                    let _ = send_interaction_callback(
                        http,
                        id,
                        token,
                        json!({
                            "type": 4,
                            "data": { "content": format!("▶️ Memuat playlist **`{}`** (**{count} lagu**) ke antrean!", pl.name) }
                        }),
                    )
                    .await;
                }
                "delete" => {
                    if !user_can_control_interaction(state, interaction) {
                        let _ = send_interaction_callback(
                            http,
                            id,
                            token,
                            json!({
                                "type": 4,
                                "data": { "content": "🔒 Hanya Owner / Admin / Manage Channels yang boleh menghapus playlist tersimpan.", "flags": 64 }
                            }),
                        )
                        .await;
                        return;
                    }
                    let msg = if state.delete_playlist(&pl_name) {
                        format!("🗑️ Playlist **`{pl_name}`** berhasil dihapus.")
                    } else {
                        format!("❌ Playlist `{pl_name}` tidak ditemukan.")
                    };
                    let _ = send_interaction_callback(
                        http,
                        id,
                        token,
                        json!({ "type": 4, "data": { "content": msg, "flags": 64 } }),
                    )
                    .await;
                }
                _ => {
                    let payload = json!({ "type": 4, "data": build_playlist_panel(state) });
                    let _ = send_interaction_callback(http, id, token, payload).await;
                }
            }
        }
        "timer" => {
            let mut mins_opt: Option<u64> = None;
            let mut action_opt: Option<String> = None;
            if let Some(opts) = interaction.pointer("/data/options").and_then(Value::as_array) {
                for opt in opts {
                    let k = opt.get("name").and_then(Value::as_str).unwrap_or("");
                    match k {
                        "minutes" => mins_opt = opt.get("value").and_then(Value::as_u64),
                        "action" => {
                            action_opt = opt.get("value").and_then(Value::as_str).map(String::from)
                        }
                        _ => {}
                    }
                }
            }
            if action_opt.as_deref() == Some("cancel") {
                if !user_can_control_interaction(state, interaction) {
                    let _ = send_interaction_callback(
                        http,
                        id,
                        token,
                        json!({ "type": 4, "data": { "content": "🔒 Perlu izin Owner / Admin / Manage Channels untuk membatalkan timer.", "flags": 64 } }),
                    )
                    .await;
                    return;
                }
                let cleared = state.clear_sleep_timer();
                let msg = if cleared {
                    "✅ Sleep Timer berhasil dibatalkan."
                } else {
                    "⚪ Tidak ada Sleep Timer yang sedang aktif."
                };
                let _ = send_interaction_callback(
                    http,
                    id,
                    token,
                    json!({ "type": 4, "data": { "content": msg } }),
                )
                .await;
                return;
            }
            if let Some(mins) = mins_opt {
                if !user_can_control_interaction(state, interaction) {
                    let _ = send_interaction_callback(
                        http,
                        id,
                        token,
                        json!({ "type": 4, "data": { "content": "🔒 Perlu izin Owner / Admin / Manage Channels untuk memasang Sleep Timer.", "flags": 64 } }),
                    )
                    .await;
                    return;
                }
                let act = if action_opt.as_deref() == Some("stop") {
                    SleepTimerAction::StopMusic
                } else {
                    SleepTimerAction::LeaveVoice
                };
                state.set_sleep_timer(mins.clamp(1, 480), act, username);
            }
            let payload = json!({ "type": 4, "data": build_timer_panel(state) });
            let _ = send_interaction_callback(http, id, token, payload).await;
        }
        "ask" => {
            let prompt = interaction
                .pointer("/data/options/0/value")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            match crate::ai::ready_state(state) {
                crate::ai::AiReadyState::NoApiKey => {
                    let _ = send_interaction_callback(
                        http,
                        id,
                        token,
                        json!({
                            "type": 4,
                            "data": { "content": crate::ai::AI_DEV_NOTICE, "flags": 64 }
                        }),
                    )
                    .await;
                    return;
                }
                crate::ai::AiReadyState::Disabled => {
                    let _ = send_interaction_callback(
                        http,
                        id,
                        token,
                        json!({
                            "type": 4,
                            "data": { "content": crate::ai::AI_DISABLED_NOTICE, "flags": 64 }
                        }),
                    )
                    .await;
                    return;
                }
                crate::ai::AiReadyState::Ready => {}
            }

            let _ = send_interaction_callback(http, id, token, json!({ "type": 5 })).await;
            let app_id = state.application_id.read().ok().and_then(|g| *g).unwrap_or(0);
            let channel_str = interaction
                .get("channel_id")
                .and_then(Value::as_str)
                .unwrap_or("0");
            let ch_u64 = channel_str.parse::<u64>().unwrap_or(0);

            match crate::ai::chat(http, state, ch_u64, user_id, &username, &prompt).await {
                Ok(reply) => {
                    let chunks = crate::ai::split_discord_chunks(&reply, 1950);
                    if let Some(first) = chunks.first() {
                        let _ = edit_original_interaction(
                            http,
                            app_id,
                            token,
                            json!({ "content": first }),
                        )
                        .await;
                    }
                    for extra in chunks.iter().skip(1) {
                        crate::discord::rest::send_channel_reply(
                            http,
                            state,
                            channel_str,
                            None,
                            json!({ "content": extra }),
                        )
                        .await;
                    }
                }
                Err(err) => {
                    let safe_err: String = err.chars().take(1900).collect();
                    let _ = edit_original_interaction(
                        http,
                        app_id,
                        token,
                        json!({ "content": safe_err }),
                    )
                    .await;
                }
            }
        }
        "ai-reset" => {
            if matches!(crate::ai::ready_state(state), crate::ai::AiReadyState::NoApiKey) {
                let _ = send_interaction_callback(
                    http,
                    id,
                    token,
                    json!({
                        "type": 4,
                        "data": { "content": crate::ai::AI_DEV_NOTICE, "flags": 64 }
                    }),
                )
                .await;
                return;
            }
            let ch_u64 = interaction
                .get("channel_id")
                .and_then(Value::as_str)
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            let cleared = state.clear_ai_memory_channel(ch_u64);
            let msg = if cleared > 0 {
                format!("🧹 Memori percakapan AI di channel ini dibersihkan (**{cleared} pesan** dihapus).")
            } else {
                "⚪ Memori percakapan AI di channel ini memang sudah kosong.".to_string()
            };
            let _ = send_interaction_callback(
                http,
                id,
                token,
                json!({ "type": 4, "data": { "content": msg } }),
            )
            .await;
        }
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_component(
    http: &Client,
    state: &Arc<AppState>,
    interaction: &Value,
    id: &str,
    token: &str,
    guild_id: Option<u64>,
    user_id: Option<u64>,
    username: String,
) {
    let custom_id = interaction
        .pointer("/data/custom_id")
        .and_then(Value::as_str)
        .unwrap_or("");

    let is_public_btn = custom_id.starts_with("music:")
        || custom_id.starts_with("mp:")
        || custom_id.starts_with("node:")
        || custom_id.starts_with("menu:")
        || custom_id.starts_with("search:")
        || custom_id.starts_with("lyrics:")
        || custom_id.starts_with("pl:")
        || custom_id.starts_with("timer:")
        || custom_id.starts_with("set:")
        || custom_id.starts_with("admin:")
        || custom_id.starts_with("info:");
    if !is_public_btn
        && custom_id != "voice:refresh"
        && !user_can_control_interaction(state, interaction)
    {
        let denied = json!({
            "type": 4,
            "data": {
                "content": "Kamu perlu permission **Manage Channels / Move Members / Administrator** untuk mengatur voice bot ini.",
                "flags": 64
            }
        });
        let _ = send_interaction_callback(http, id, token, denied).await;
        return;
    }

    if custom_id == "menu:jump" {
        let page = interaction
            .pointer("/data/values/0")
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(0);
        let payload = json!({ "type": 7, "data": build_menu_hub(state, page) });
        if let Err(err) = send_interaction_callback(http, id, token, payload).await {
            state.log_err(format!("[Discord UI] {err}"));
        }
        return;
    }

    if custom_id.starts_with("menu:") {
        if let Some(page) = custom_id
            .rsplit(':')
            .next()
            .and_then(|s| s.parse::<usize>().ok())
        {
            let payload = json!({ "type": 7, "data": build_menu_hub(state, page) });
            if let Err(err) = send_interaction_callback(http, id, token, payload).await {
                state.log_err(format!("[Discord UI] {err}"));
            }
        }
        return;
    }

    if custom_id == "info:refresh" {
        let payload = json!({ "type": 7, "data": build_info_panel(state) });
        let _ = send_interaction_callback(http, id, token, payload).await;
        return;
    }

    if let Some(search_id_str) = custom_id.strip_prefix("search:pick:") {
        let search_id = search_id_str.parse::<u64>().unwrap_or(0);
        let idx = interaction
            .pointer("/data/values/0")
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(0);
        let Some(mut track) = state.get_search_track(search_id, idx) else {
            let _ = send_interaction_callback(
                http,
                id,
                token,
                json!({
                    "type": 4,
                    "data": { "content": "❌ Hasil pencarian sudah kedaluwarsa, silakan jalankan `/search` lagi.", "flags": 64 }
                }),
            )
            .await;
            return;
        };
        track.requested_by = username;
        track.requested_by_id = user_id;
        if !ensure_voice_for_play(state, guild_id, user_id) {
            let _ = send_interaction_callback(
                http,
                id,
                token,
                json!({
                    "type": 4,
                    "data": { "content": "Masuk voice channel dulu atau pilih channel lewat `/voice` sebelum memutar lagu.", "flags": 64 }
                }),
            )
            .await;
            return;
        }
        let title = track.title.clone();
        let url = track.webpage_url.clone();
        let dur = format_track_duration(track.duration_secs);
        let was_playing = state.current_track().is_some();
        let pos = state.queue_snapshot().len() + 1;
        state.send_music(MusicCommand::Enqueue(track));

        if was_playing {
            let payload = json!({
                "type": 7,
                "data": {
                    "embeds": [{
                        "title": "➕ Dipilih dari Pencarian",
                        "color": 0x2ECC71u32,
                        "description": format!("Antrean **#{pos}**:\n💿 [{title}]({url}) `({dur})`")
                    }],
                    "components": []
                }
            });
            let _ = send_interaction_callback(http, id, token, payload).await;
        } else {
            if let (Some(ch), Some(mid)) = (
                interaction
                    .get("channel_id")
                    .and_then(Value::as_str)
                    .and_then(|s| s.parse::<u64>().ok()),
                interaction
                    .pointer("/message/id")
                    .and_then(Value::as_str)
                    .and_then(|s| s.parse::<u64>().ok()),
            ) {
                state.set_music_panel_target(ch, mid);
            }
            tokio::time::sleep(Duration::from_millis(220)).await;
            let payload = json!({ "type": 7, "data": build_music_panel(state) });
            let _ = send_interaction_callback(http, id, token, payload).await;
        }
        return;
    }

    if custom_id.starts_with("lyrics:") {
        let parts: Vec<&str> = custom_id.split(':').collect();
        if parts.len() == 4 {
            let lid = parts[2].parse::<u64>().unwrap_or(0);
            let page = parts[3].parse::<usize>().unwrap_or(0);
            if let Some(res) = state.get_lyrics(lid) {
                let payload = json!({ "type": 7, "data": build_lyrics_panel(lid, &res, page) });
                let _ = send_interaction_callback(http, id, token, payload).await;
                return;
            }
        }
        let _ = send_interaction_callback(
            http,
            id,
            token,
            json!({ "type": 4, "data": { "content": "Lirik sudah kedaluwarsa, jalankan `/lyrics` lagi.", "flags": 64 } }),
        )
        .await;
        return;
    }

    if custom_id.starts_with("pl:") {
        match custom_id {
            "pl:save_modal" => {
                let _ = send_interaction_callback(http, id, token, build_save_playlist_modal()).await;
                return;
            }
            "pl:refresh" => {
                let _ = send_interaction_callback(
                    http,
                    id,
                    token,
                    json!({ "type": 7, "data": build_playlist_panel(state) }),
                )
                .await;
                return;
            }
            "pl:load" => {
                let chosen = interaction
                    .pointer("/data/values/0")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let Some(pl) = state.get_playlist_by_name(chosen) else {
                    let _ = send_interaction_callback(
                        http,
                        id,
                        token,
                        json!({ "type": 4, "data": { "content": "❌ Playlist tidak ditemukan.", "flags": 64 } }),
                    )
                    .await;
                    return;
                };
                if !ensure_voice_for_play(state, guild_id, user_id) {
                    let _ = send_interaction_callback(
                        http,
                        id,
                        token,
                        json!({ "type": 4, "data": { "content": "Masuk voice channel dulu atau pilih channel lewat `/voice`.", "flags": 64 } }),
                    )
                    .await;
                    return;
                }
                let count = pl.tracks.len();
                for t in &pl.tracks {
                    state.send_music(MusicCommand::Enqueue(
                        t.to_runtime_track(username.clone(), user_id),
                    ));
                }
                let _ = send_interaction_callback(
                    http,
                    id,
                    token,
                    json!({
                        "type": 4,
                        "data": { "content": format!("▶️ Playlist **`{}`** (**{count} lagu**) dimasukkan ke antrean!", pl.name) }
                    }),
                )
                .await;
                return;
            }
            "pl:delete" => {
                if !user_can_control_interaction(state, interaction) {
                    let _ = send_interaction_callback(
                        http,
                        id,
                        token,
                        json!({ "type": 4, "data": { "content": "🔒 Hanya Owner / Admin / Manage Channels yang boleh menghapus playlist.", "flags": 64 } }),
                    )
                    .await;
                    return;
                }
                if let Some(chosen) = interaction
                    .pointer("/data/values/0")
                    .and_then(Value::as_str)
                {
                    state.delete_playlist(chosen);
                }
                let _ = send_interaction_callback(
                    http,
                    id,
                    token,
                    json!({ "type": 7, "data": build_playlist_panel(state) }),
                )
                .await;
                return;
            }
            _ => return,
        }
    }

    if custom_id.starts_with("timer:") {
        if custom_id != "timer:refresh" && !user_can_control_interaction(state, interaction) {
            let _ = send_interaction_callback(
                http,
                id,
                token,
                json!({ "type": 4, "data": { "content": "🔒 Perlu izin Owner / Admin / Manage Channels untuk mengatur Sleep Timer.", "flags": 64 } }),
            )
            .await;
            return;
        }
        if custom_id == "timer:cancel" {
            state.clear_sleep_timer();
        } else if let Some(rest) = custom_id.strip_prefix("timer:set:") {
            let parts: Vec<&str> = rest.split(':').collect();
            if parts.len() == 2 {
                if let Ok(mins) = parts[0].parse::<u64>() {
                    let act = if parts[1] == "stop" {
                        SleepTimerAction::StopMusic
                    } else {
                        SleepTimerAction::LeaveVoice
                    };
                    state.set_sleep_timer(mins.clamp(1, 480), act, username);
                }
            }
        }
        let _ = send_interaction_callback(
            http,
            id,
            token,
            json!({ "type": 7, "data": build_timer_panel(state) }),
        )
        .await;
        return;
    }

    if custom_id.starts_with("admin:") {
        handle_admin_component(
            http,
            state,
            interaction,
            id,
            token,
            guild_id,
            &username,
            custom_id,
        )
        .await;
        return;
    }

    if custom_id.starts_with("set:") {
        if custom_id != "set:refresh" && !user_is_owner_or_admin(state, interaction) {
            let _ = send_interaction_callback(
                http,
                id,
                token,
                json!({ "type": 4, "data": { "content": "🔒 Hanya Owner Bot / Server Administrator yang boleh mengubah Settings.", "flags": 64 } }),
            )
            .await;
            return;
        }
        match custom_id {
            "set:public" => {
                let on = state.toggle_public_controls();
                state.log(format!("[Settings] Public Controls -> {on}"));
            }
            "set:autoleave" => {
                let on = state.toggle_auto_leave_empty();
                state.log(format!("[Settings] Auto-Leave Empty -> {on}"));
            }
            "set:vol" => {
                let vol = state.cycle_default_volume();
                state.send_music(MusicCommand::SetVolume(vol));
                state.log(format!("[Settings] Default Volume -> {vol}%"));
            }
            "set:resync" => {
                let http_c = http.clone();
                let st_c = Arc::clone(state);
                tokio::spawn(async move {
                    let _ = reset_and_resync_commands(&http_c, &st_c, guild_id).await;
                });
                let _ = send_interaction_callback(
                    http,
                    id,
                    token,
                    json!({ "type": 4, "data": { "content": "🔄 Slash command sedang di-sync ulang di server ini!", "flags": 64 } }),
                )
                .await;
                return;
            }
            "set:refresh" => {}
            _ => return,
        }
        let _ = send_interaction_callback(
            http,
            id,
            token,
            json!({ "type": 7, "data": build_settings_panel(state) }),
        )
        .await;
        return;
    }

    if custom_id.starts_with("node:") {
        match custom_id {
            "node:add_modal" => {
                if !user_is_owner_or_admin(state, interaction) {
                    let _ = send_interaction_callback(
                        http,
                        id,
                        token,
                        json!({
                            "type": 4,
                            "data": {
                                "content": "🔒 Hanya Owner / Administrator yang boleh menambahkan custom node.",
                                "flags": 64
                            }
                        }),
                    )
                    .await;
                    return;
                }
                let _ = send_interaction_callback(http, id, token, build_add_node_modal()).await;
                return;
            }
            "node:clear_custom" => {
                if !user_is_owner_or_admin(state, interaction) {
                    let _ = send_interaction_callback(
                        http,
                        id,
                        token,
                        json!({
                            "type": 4,
                            "data": {
                                "content": "🔒 Hanya Owner / Administrator yang boleh menghapus custom node.",
                                "flags": 64
                            }
                        }),
                    )
                    .await;
                    return;
                }
                let removed = state.clear_custom_lavalink_nodes();
                state.log(format!("[Lavalink] Cleared {removed} custom node(s) via /node."));
                if removed > 0 {
                    state.request_lavalink_node(None);
                    tokio::time::sleep(Duration::from_millis(600)).await;
                }
            }
            "node:next" => {
                if !user_is_owner_or_admin(state, interaction) {
                    let _ = send_interaction_callback(
                        http,
                        id,
                        token,
                        json!({
                            "type": 4,
                            "data": {
                                "content": "🔒 Hanya Owner / Administrator yang boleh mengganti node Lavalink.",
                                "flags": 64
                            }
                        }),
                    )
                    .await;
                    return;
                }
                state.request_lavalink_node(None);
                tokio::time::sleep(Duration::from_millis(900)).await;
            }
            "node:select" => {
                if !user_is_owner_or_admin(state, interaction) {
                    let _ = send_interaction_callback(
                        http,
                        id,
                        token,
                        json!({
                            "type": 4,
                            "data": {
                                "content": "🔒 Hanya Owner / Administrator yang boleh mengganti node Lavalink.",
                                "flags": 64
                            }
                        }),
                    )
                    .await;
                    return;
                }
                if let Some(chosen) = interaction
                    .pointer("/data/values/0")
                    .and_then(Value::as_str)
                {
                    state.log(format!("[Lavalink] Switching node to '{chosen}' via /node menu..."));
                    state.request_lavalink_node(Some(chosen.to_string()));
                    tokio::time::sleep(Duration::from_millis(900)).await;
                }
            }
            "node:refresh" => {}
            _ => return,
        }
        let payload = json!({ "type": 7, "data": build_node_panel(state) });
        let _ = send_interaction_callback(http, id, token, payload).await;
        return;
    }

    if custom_id.starts_with("mp:") {
        let is_ephemeral = (interaction
            .pointer("/message/flags")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            & 64)
            != 0;
        if !is_ephemeral {
            if let (Some(ch), Some(mid)) = (
                interaction
                    .get("channel_id")
                    .and_then(Value::as_str)
                    .and_then(|s| s.parse::<u64>().ok()),
                interaction
                    .pointer("/message/id")
                    .and_then(Value::as_str)
                    .and_then(|s| s.parse::<u64>().ok()),
            ) {
                state.set_music_panel_target(ch, mid);
            }
        }

        if custom_id == "mp:queue" {
            let mut data = build_queue_embed(state);
            data["flags"] = json!(64);
            let _ =
                send_interaction_callback(http, id, token, json!({ "type": 4, "data": data })).await;
            return;
        }

        if custom_id == "mp:lyrics" {
            let Some(cur) = state.current_track() else {
                let _ = send_interaction_callback(
                    http,
                    id,
                    token,
                    json!({ "type": 4, "data": { "content": "Tidak ada lagu yang sedang diputar.", "flags": 64 } }),
                )
                .await;
                return;
            };
            let _ = send_interaction_callback(
                http,
                id,
                token,
                json!({ "type": 5, "data": { "flags": 64 } }),
            )
            .await;
            let app_id = state.application_id.read().ok().and_then(|g| *g).unwrap_or(0);
            let q = if !cur.author.is_empty() && !cur.author.eq_ignore_ascii_case("Unknown Artist")
            {
                format!("{} {}", cur.author, cur.title)
            } else {
                cur.title
            };
            match music::lyrics::fetch_lyrics(http, &q).await {
                Ok(res) => {
                    let lid = state.cache_lyrics(res.clone());
                    edit_original_interaction(http, app_id, token, build_lyrics_panel(lid, &res, 0))
                        .await;
                }
                Err(err) => {
                    edit_original_interaction(
                        http,
                        app_id,
                        token,
                        json!({ "content": format!("❌ {err}") }),
                    )
                    .await;
                }
            }
            return;
        }

        match custom_id {
            "mp:seek_back" => {
                state.send_music(MusicCommand::SeekRelative(-15_000));
                tokio::time::sleep(Duration::from_millis(160)).await;
            }
            "mp:seek_fwd" => {
                state.send_music(MusicCommand::SeekRelative(15_000));
                tokio::time::sleep(Duration::from_millis(160)).await;
            }
            "mp:vol_down" => {
                state.send_music(MusicCommand::VolumeDown);
                tokio::time::sleep(Duration::from_millis(120)).await;
            }
            "mp:vol_up" => {
                state.send_music(MusicCommand::VolumeUp);
                tokio::time::sleep(Duration::from_millis(120)).await;
            }
            "mp:back" => {
                state.send_music(MusicCommand::Back);
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            "mp:pause" => {
                state.send_music(MusicCommand::TogglePause);
                tokio::time::sleep(Duration::from_millis(120)).await;
            }
            "mp:skip" => {
                state.send_music(MusicCommand::Skip);
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            "mp:stop" => {
                state.send_music(MusicCommand::Stop);
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
            "mp:shuffle" => {
                state.send_music(MusicCommand::Shuffle);
                tokio::time::sleep(Duration::from_millis(120)).await;
            }
            "mp:loop" => {
                state.send_music(MusicCommand::CycleLoop);
                tokio::time::sleep(Duration::from_millis(120)).await;
            }
            "mp:autoplay" => {
                state.send_music(MusicCommand::ToggleAutoplay);
                tokio::time::sleep(Duration::from_millis(120)).await;
            }
            "mp:refresh" => {}
            _ => return,
        }

        let payload = json!({ "type": 7, "data": build_music_panel(state) });
        if let Err(err) = send_interaction_callback(http, id, token, payload).await {
            state.log_err(format!("[Discord UI] {err}"));
        }
        return;
    }

    match custom_id {
        "voice:join" => {
            state.send_cmd(BotCommand::JoinOrReconnect);
            tokio::time::sleep(Duration::from_millis(180)).await;
        }
        "voice:leave" => {
            state.send_cmd(BotCommand::Leave(guild_id));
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
            let target_gid = guild_id.or_else(|| state.guild_id());
            let channel_id = interaction
                .pointer("/data/values/0")
                .and_then(Value::as_str)
                .and_then(|s| s.parse::<u64>().ok());

            if let (Some(gid), Some(cid)) = (target_gid, channel_id) {
                state.send_cmd(BotCommand::SetTarget {
                    guild_id: gid,
                    channel_id: cid,
                });
                tokio::time::sleep(Duration::from_millis(180)).await;
            }
        }
        "music:pause" => {
            state.send_music(MusicCommand::TogglePause);
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        "music:skip" => {
            state.send_music(MusicCommand::Skip);
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        "music:stop" => {
            state.send_music(MusicCommand::Stop);
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        "voice:refresh" => {}
        _ => return,
    }

    let payload = json!({ "type": 7, "data": build_voice_panel(state) });
    if let Err(err) = send_interaction_callback(http, id, token, payload).await {
        state.log_err(format!("[Discord UI] {err}"));
    }
}

fn extract_modal_field(interaction: &Value, field_id: &str) -> String {
    let Some(rows) = interaction
        .pointer("/data/components")
        .and_then(Value::as_array)
    else {
        return String::new();
    };
    for row in rows {
        if let Some(comps) = row.get("components").and_then(Value::as_array) {
            for comp in comps {
                if comp.get("custom_id").and_then(Value::as_str) == Some(field_id) {
                    return comp
                        .get("value")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_string();
                }
            }
        }
    }
    String::new()
}

async fn handle_modal_submit(
    http: &Client,
    state: &Arc<AppState>,
    interaction: &Value,
    id: &str,
    token: &str,
    username: String,
) {
    let custom_id = interaction
        .pointer("/data/custom_id")
        .and_then(Value::as_str)
        .unwrap_or("");
    if custom_id == "pl:save_submit" {
        let name = extract_modal_field(interaction, "name");
        if state.get_playlist_by_name(&name).is_some()
            && !user_can_control_interaction(state, interaction)
        {
            let _ = send_interaction_callback(
                http,
                id,
                token,
                json!({
                    "type": 4,
                    "data": { "content": "🔒 Playlist dengan nama tersebut sudah ada. Hanya Owner / Admin / Manage Channels yang boleh menimpanya.", "flags": 64 }
                }),
            )
            .await;
            return;
        }
        match state.save_current_playlist(&name, username) {
            Ok((saved_name, count)) => {
                let mut panel = build_playlist_panel(state);
                panel["content"] = json!(format!(
                    "✅ Playlist **`{saved_name}`** (**{count} lagu**) berhasil disimpan!"
                ));
                panel["flags"] = json!(64);
                let _ = send_interaction_callback(
                    http,
                    id,
                    token,
                    json!({ "type": 4, "data": panel }),
                )
                .await;
            }
            Err(err) => {
                let _ = send_interaction_callback(
                    http,
                    id,
                    token,
                    json!({ "type": 4, "data": { "content": format!("❌ {err}"), "flags": 64 } }),
                )
                .await;
            }
        }
        return;
    }
    if custom_id != "node:add_submit" {
        return;
    }
    if !user_is_owner_or_admin(state, interaction) {
        let _ = send_interaction_callback(
            http,
            id,
            token,
            json!({
                "type": 4,
                "data": {
                    "content": "🔒 Hanya Owner / Administrator yang boleh menambahkan custom node.",
                    "flags": 64
                }
            }),
        )
        .await;
        return;
    }

    let raw_host = extract_modal_field(interaction, "host");
    let raw_port = extract_modal_field(interaction, "port");
    let raw_password = extract_modal_field(interaction, "password");
    let raw_secure = extract_modal_field(interaction, "secure");
    let raw_label = extract_modal_field(interaction, "label");

    let host = raw_host
        .trim_matches(|c| c == '"' || c == '\'' || c == ' ')
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_start_matches("wss://")
        .trim_start_matches("ws://")
        .split('/')
        .next()
        .unwrap_or("")
        .trim()
        .to_string();

    let port = match raw_port.trim().parse::<u16>() {
        Ok(p) if p > 0 => p,
        _ => {
            let _ = send_interaction_callback(
                http,
                id,
                token,
                json!({
                    "type": 4,
                    "data": {
                        "content": format!("❌ Port `{raw_port}` tidak valid. Masukkan angka 1–65535 (contoh `443` atau `2333`)."),
                        "flags": 64
                    }
                }),
            )
            .await;
            return;
        }
    };

    let password = raw_password
        .trim()
        .trim_matches('"')
        .trim_matches('\'')
        .to_string();

    let host_invalid = host.is_empty()
        || host.contains('@')
        || host.contains(':')
        || host.chars().any(char::is_whitespace);
    if host_invalid || password.is_empty() {
        let _ = send_interaction_callback(
            http,
            id,
            token,
            json!({
                "type": 4,
                "data": {
                    "content": "❌ Host (tanpa port/spasi) dan Password tidak boleh kosong atau tidak valid.",
                    "flags": 64
                }
            }),
        )
        .await;
        return;
    }

    let secure = match raw_secure.to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "y" | "ssl" | "tls" | "on" => true,
        "false" | "0" | "no" | "n" | "http" | "off" => false,
        _ => port == 443,
    };

    let name: String = if raw_label.is_empty() {
        format!("custom-{host}:{port}").chars().take(60).collect()
    } else {
        raw_label.chars().take(40).collect()
    };

    let node = LavalinkNodeConfig {
        name: name.clone(),
        host: host.clone(),
        port,
        password,
        secure,
    };

    // Defer ephemeral response while probing the custom Lavalink node
    let _ = send_interaction_callback(
        http,
        id,
        token,
        json!({ "type": 5, "data": { "flags": 64 } }),
    )
    .await;

    let app_id = match state.application_id.read().ok().and_then(|g| *g) {
        Some(a) => a,
        None => return,
    };

    let ok = music::lavalink::probe_node(http, &node, false).await;
    if !ok {
        let _ = edit_original_interaction(
            http,
            app_id,
            token,
            json!({
                "content": format!(
                    "❌ Gagal terhubung ke `{}` (`{}:{}` | SSL: `{}`). Pastikan host, port, password, dan opsi SSL benar (Lavalink v4). Node aktif sebelumnya tetap dipertahankan.",
                    node.name, node.host, node.port, node.secure
                )
            }),
        )
        .await;
        return;
    }

    state.log(format!(
        "[Lavalink] Added custom node '{}' ({}:{}, ssl={}) via /node modal.",
        node.name, node.host, node.port, node.secure
    ));
    state.add_custom_lavalink_node(node.clone());
    state.request_lavalink_node(Some(name.clone()));
    tokio::time::sleep(Duration::from_millis(1200)).await;

    let mut panel = build_node_panel(state);
    panel["content"] = json!(format!(
        "✅ Custom node **`{}`** (`{}:{}` | SSL: `{}`) berhasil diverifikasi, disimpan ke `.bin/state.json`, dan langsung dipakai!",
        node.name, node.host, node.port, node.secure
    ));
    let _ = edit_original_interaction(http, app_id, token, panel).await;
}
