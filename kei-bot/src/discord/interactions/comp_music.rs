use std::{sync::Arc, time::Duration};

use reqwest::Client;
use serde_json::{json, Value};

use super::reply_ephemeral;
use crate::{
    discord::{
        panels_extra::{build_lyrics_panel, build_playlist_panel, build_save_playlist_modal, build_timer_panel},
        rest::{
            edit_original_interaction, ensure_voice_for_play, send_interaction_callback,
            user_can_control_interaction,
        },
        ui_embeds::{
            build_music_panel, build_queue_embed, build_voice_panel, sync_music_panel_with_card,
        },
    },
    music,
    state::{format_track_duration, AppState, BotCommand, MusicCommand, SleepTimerAction},
};

#[allow(clippy::too_many_arguments)]
pub(super) async fn handle_music_component(
    http: &Client,
    state: &Arc<AppState>,
    interaction: &Value,
    id: &str,
    token: &str,
    guild_id: Option<u64>,
    user_id: Option<u64>,
    username: String,
    custom_id: &str,
) {
    if let Some(search_id_str) = custom_id.strip_prefix("search:pick:") {
        handle_search_pick(http, state, interaction, id, token, guild_id, user_id, username, search_id_str)
            .await;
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
        reply_ephemeral(http, id, token, "Lirik sudah kedaluwarsa, jalankan `/lyrics` lagi.").await;
        return;
    }

    if custom_id.starts_with("pl:") {
        handle_playlist_component(http, state, interaction, id, token, guild_id, user_id, username, custom_id)
            .await;
        return;
    }

    if custom_id.starts_with("timer:") {
        if custom_id != "timer:refresh" && !user_can_control_interaction(state, interaction) {
            reply_ephemeral(
                http,
                id,
                token,
                "🔒 Perlu izin Owner / Admin / Manage Channels untuk mengatur Sleep Timer.",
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

    if custom_id.starts_with("mp:") {
        handle_music_panel_component(http, state, interaction, id, token, custom_id).await;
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

#[allow(clippy::too_many_arguments)]
async fn handle_search_pick(
    http: &Client,
    state: &Arc<AppState>,
    interaction: &Value,
    id: &str,
    token: &str,
    guild_id: Option<u64>,
    user_id: Option<u64>,
    username: String,
    search_id_str: &str,
) {
    let search_id = search_id_str.parse::<u64>().unwrap_or(0);
    let idx = interaction
        .pointer("/data/values/0")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(0);
    let Some(mut track) = state.get_search_track(search_id, idx) else {
        reply_ephemeral(
            http,
            id,
            token,
            "❌ Hasil pencarian sudah kedaluwarsa, silakan jalankan `/search` lagi.",
        )
        .await;
        return;
    };
    track.requested_by = username;
    track.requested_by_id = user_id;
    if !ensure_voice_for_play(state, guild_id, user_id) {
        reply_ephemeral(
            http,
            id,
            token,
            "Masuk voice channel dulu atau pilih channel lewat `/voice` sebelum memutar lagu.",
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
        if send_interaction_callback(http, id, token, payload).await.is_ok() {
            let http_c = http.clone();
            let st_c = Arc::clone(state);
            tokio::spawn(async move {
                sync_music_panel_with_card(&http_c, &st_c).await;
            });
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_playlist_component(
    http: &Client,
    state: &Arc<AppState>,
    interaction: &Value,
    id: &str,
    token: &str,
    guild_id: Option<u64>,
    user_id: Option<u64>,
    username: String,
    custom_id: &str,
) {
    match custom_id {
        "pl:save_modal" => {
            let _ = send_interaction_callback(http, id, token, build_save_playlist_modal()).await;
        }
        "pl:refresh" => {
            let _ = send_interaction_callback(
                http,
                id,
                token,
                json!({ "type": 7, "data": build_playlist_panel(state) }),
            )
            .await;
        }
        "pl:load" => {
            let chosen = interaction
                .pointer("/data/values/0")
                .and_then(Value::as_str)
                .unwrap_or("");
            let Some(pl) = state.get_playlist_by_name(chosen) else {
                reply_ephemeral(http, id, token, "❌ Playlist tidak ditemukan.").await;
                return;
            };
            if !ensure_voice_for_play(state, guild_id, user_id) {
                reply_ephemeral(
                    http,
                    id,
                    token,
                    "Masuk voice channel dulu atau pilih channel lewat `/voice`.",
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
        }
        "pl:delete" => {
            if !user_can_control_interaction(state, interaction) {
                reply_ephemeral(
                    http,
                    id,
                    token,
                    "🔒 Hanya Owner / Admin / Manage Channels yang boleh menghapus playlist.",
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
        }
        _ => {}
    }
}

async fn handle_music_panel_component(
    http: &Client,
    state: &Arc<AppState>,
    interaction: &Value,
    id: &str,
    token: &str,
    custom_id: &str,
) {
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
        let _ = send_interaction_callback(http, id, token, json!({ "type": 4, "data": data })).await;
        return;
    }

    if custom_id == "mp:lyrics" {
        let Some(cur) = state.current_track() else {
            reply_ephemeral(http, id, token, "Tidak ada lagu yang sedang diputar.").await;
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
        let q = if !cur.author.is_empty() && !cur.author.eq_ignore_ascii_case("Unknown Artist") {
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
        "mp:filter" => {
            if let Some(preset) = interaction.pointer("/data/values/0").and_then(Value::as_str) {
                let norm = state.set_audio_filter(preset);
                state.send_music(MusicCommand::SetFilter(norm));
                tokio::time::sleep(Duration::from_millis(120)).await;
            }
        }
        "mp:jump" => {
            if let Some(idx) = interaction
                .pointer("/data/values/0")
                .and_then(Value::as_str)
                .and_then(|s| s.parse::<usize>().ok())
            {
                state.send_music(MusicCommand::JumpTo(idx));
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        }
        "mp:refresh" => {}
        _ => return,
    }

    let payload = json!({ "type": 7, "data": build_music_panel(state) });
    if let Err(err) = send_interaction_callback(http, id, token, payload).await {
        state.log_err(format!("[Discord UI] {err}"));
    } else if !is_ephemeral
        && matches!(
            custom_id,
            "mp:pause"
                | "mp:filter"
                | "mp:seek_back"
                | "mp:seek_fwd"
                | "mp:vol_down"
                | "mp:vol_up"
                | "mp:autoplay"
                | "mp:refresh"
        )
    {
        let http_c = http.clone();
        let st_c = Arc::clone(state);
        tokio::spawn(async move {
            sync_music_panel_with_card(&http_c, &st_c).await;
        });
    }
}
