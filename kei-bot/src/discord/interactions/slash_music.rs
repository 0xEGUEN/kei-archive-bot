use std::{sync::Arc, time::Duration};

use reqwest::Client;
use serde_json::{json, Value};

use super::reply_ephemeral;
use crate::{
    discord::{
        panels_extra::{build_lyrics_panel, build_playlist_panel, build_search_panel, build_timer_panel},
        rest::{
            edit_original_interaction, edit_original_interaction_with_file, ensure_voice_for_play,
            send_interaction_callback, user_can_control_interaction,
        },
        ui_embeds::{
            build_leave_reply, build_music_panel, build_music_panel_with_card_ref,
            build_queue_embed, build_voice_panel, sync_music_panel_with_card, track_card_key,
        },
    },
    music,
    state::{
        format_mm_ss, format_track_duration, parse_seek_input, AppState, BotCommand, MusicCommand,
        SleepTimerAction,
    },
};

#[allow(clippy::too_many_arguments)]
pub(super) async fn handle_music_slash(
    http: &Client,
    state: &Arc<AppState>,
    interaction: &Value,
    id: &str,
    token: &str,
    guild_id: Option<u64>,
    user_id: Option<u64>,
    username: String,
    name: &str,
) {
    match name {
        "voice" => {
            let payload = json!({ "type": 4, "data": build_voice_panel(state) });
            if let Err(err) = send_interaction_callback(http, id, token, payload).await {
                state.log_err(format!("[Discord UI] {err}"));
            }
        }
        "leave" => {
            if !user_can_control_interaction(state, interaction) {
                reply_ephemeral(
                    http,
                    id,
                    token,
                    "Kamu perlu permission **Manage Channels / Move Members / Administrator** (atau Owner bot) untuk mengeluarkan bot dari voice channel.",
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
            handle_play_slash(http, state, interaction, id, token, guild_id, user_id, username)
                .await;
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
        "lyrics" => handle_lyrics_slash(http, state, interaction, id, token).await,
        "seek" => handle_seek_slash(http, state, interaction, id, token).await,
        "playlist" => handle_playlist_slash(http, state, interaction, id, token, guild_id, user_id, username).await,
        "timer" => handle_timer_slash(http, state, interaction, id, token, username).await,
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_play_slash(
    http: &Client,
    state: &Arc<AppState>,
    interaction: &Value,
    id: &str,
    token: &str,
    guild_id: Option<u64>,
    user_id: Option<u64>,
    username: String,
) {
    let query = interaction
        .pointer("/data/options/0/value")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();

    if let Err(err) = send_interaction_callback(http, id, token, json!({ "type": 5 })).await {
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
                tokio::time::sleep(Duration::from_millis(250)).await;
                let sent = if let Some(png) = music::card::build_or_get_music_card_png(state).await {
                    edit_original_interaction_with_file(
                        http,
                        app_id,
                        token,
                        build_music_panel_with_card_ref(state),
                        "card.png",
                        png,
                    )
                    .await
                    .map(|ids| (ids, true))
                } else {
                    None
                };
                let (ids, uploaded) = match sent {
                    Some(v) => v,
                    None => (
                        edit_original_interaction(http, app_id, token, build_music_panel(state))
                            .await
                            .unwrap_or((0, 0)),
                        false,
                    ),
                };
                if ids.0 != 0 && ids.1 != 0 {
                    state.set_music_panel_target(ids.0, ids.1);
                    if uploaded {
                        if let Some(t) = state.current_track() {
                            state.set_music_panel_card_uploaded(ids.1, Some(track_card_key(&t)));
                        }
                    } else {
                        let http_c = http.clone();
                        let st_c = Arc::clone(state);
                        tokio::spawn(async move {
                            tokio::time::sleep(Duration::from_millis(450)).await;
                            sync_music_panel_with_card(&http_c, &st_c).await;
                        });
                    }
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
                tokio::time::sleep(Duration::from_millis(280)).await;
                let sent = if let Some(png) = music::card::build_or_get_music_card_png(state).await {
                    edit_original_interaction_with_file(
                        http,
                        app_id,
                        token,
                        build_music_panel_with_card_ref(state),
                        "card.png",
                        png,
                    )
                    .await
                    .map(|ids| (ids, true))
                } else {
                    None
                };
                let (ids, uploaded) = match sent {
                    Some(v) => v,
                    None => (
                        edit_original_interaction(http, app_id, token, build_music_panel(state))
                            .await
                            .unwrap_or((0, 0)),
                        false,
                    ),
                };
                if ids.0 != 0 && ids.1 != 0 {
                    state.set_music_panel_target(ids.0, ids.1);
                    if uploaded {
                        if let Some(t) = state.current_track() {
                            state.set_music_panel_card_uploaded(ids.1, Some(track_card_key(&t)));
                        }
                    } else {
                        let http_c = http.clone();
                        let st_c = Arc::clone(state);
                        tokio::spawn(async move {
                            tokio::time::sleep(Duration::from_millis(450)).await;
                            sync_music_panel_with_card(&http_c, &st_c).await;
                        });
                    }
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

async fn handle_lyrics_slash(
    http: &Client,
    state: &Arc<AppState>,
    interaction: &Value,
    id: &str,
    token: &str,
) {
    let opt_query = interaction
        .pointer("/data/options/0/value")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let query = match opt_query {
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
                reply_ephemeral(
                    http,
                    id,
                    token,
                    "Tidak ada lagu yang sedang diputar. Ketik `/lyrics query:<judul lagu>` untuk mencari lirik.",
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
            edit_original_interaction(http, app_id, token, build_lyrics_panel(lid, &res, 0)).await;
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

async fn handle_seek_slash(
    http: &Client,
    state: &Arc<AppState>,
    interaction: &Value,
    id: &str,
    token: &str,
) {
    let raw_time = interaction
        .pointer("/data/options/0/value")
        .and_then(Value::as_str)
        .unwrap_or("");
    let Some(cur) = state.current_track() else {
        reply_ephemeral(
            http,
            id,
            token,
            "Tidak ada musik yang sedang diputar untuk di-seek.",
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
            reply_ephemeral(http, id, token, &format!("❌ {err}")).await;
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_playlist_slash(
    http: &Client,
    state: &Arc<AppState>,
    interaction: &Value,
    id: &str,
    token: &str,
    guild_id: Option<u64>,
    user_id: Option<u64>,
    username: String,
) {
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
            let clean_name = crate::music::playlists::sanitize_playlist_name(&pl_name);
            if state.get_playlist_by_name(&clean_name).is_some()
                && !user_can_control_interaction(state, interaction)
            {
                reply_ephemeral(
                    http,
                    id,
                    token,
                    "🔒 Playlist dengan nama tersebut sudah ada. Hanya Owner / Admin / Manage Channels yang boleh menimpanya.",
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
                    reply_ephemeral(http, id, token, &format!("❌ {err}")).await;
                }
            }
        }
        "load" => {
            let Some(pl) = state.get_playlist_by_name(&pl_name) else {
                reply_ephemeral(
                    http,
                    id,
                    token,
                    &format!("❌ Playlist `{pl_name}` tidak ditemukan. Cek daftar lewat `/playlist`."),
                )
                .await;
                return;
            };
            if !ensure_voice_for_play(state, guild_id, user_id) {
                reply_ephemeral(
                    http,
                    id,
                    token,
                    "Masuk voice channel dulu atau pilih channel lewat `/voice` sebelum memuat playlist.",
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
                reply_ephemeral(
                    http,
                    id,
                    token,
                    "🔒 Hanya Owner / Admin / Manage Channels yang boleh menghapus playlist tersimpan.",
                )
                .await;
                return;
            }
            let msg = if state.delete_playlist(&pl_name) {
                format!("🗑️ Playlist **`{pl_name}`** berhasil dihapus.")
            } else {
                format!("❌ Playlist `{pl_name}` tidak ditemukan.")
            };
            reply_ephemeral(http, id, token, &msg).await;
        }
        _ => {
            let payload = json!({ "type": 4, "data": build_playlist_panel(state) });
            let _ = send_interaction_callback(http, id, token, payload).await;
        }
    }
}

async fn handle_timer_slash(
    http: &Client,
    state: &Arc<AppState>,
    interaction: &Value,
    id: &str,
    token: &str,
    username: String,
) {
    let mut mins_opt: Option<u64> = None;
    let mut action_opt: Option<String> = None;
    if let Some(opts) = interaction.pointer("/data/options").and_then(Value::as_array) {
        for opt in opts {
            let k = opt.get("name").and_then(Value::as_str).unwrap_or("");
            match k {
                "minutes" => mins_opt = opt.get("value").and_then(Value::as_u64),
                "action" => action_opt = opt.get("value").and_then(Value::as_str).map(String::from),
                _ => {}
            }
        }
    }
    if action_opt.as_deref() == Some("cancel") {
        if !user_can_control_interaction(state, interaction) {
            reply_ephemeral(
                http,
                id,
                token,
                "🔒 Perlu izin Owner / Admin / Manage Channels untuk membatalkan timer.",
            )
            .await;
            return;
        }
        let msg = if state.clear_sleep_timer() {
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
            reply_ephemeral(
                http,
                id,
                token,
                "🔒 Perlu izin Owner / Admin / Manage Channels untuk memasang Sleep Timer.",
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
