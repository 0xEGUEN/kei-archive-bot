use std::{sync::Arc, time::Duration};

use reqwest::Client;
use serde_json::{json, Value};

use crate::{
    discord::{
        panels_extra::{build_lyrics_panel, build_search_panel, build_timer_panel},
        rest::{
            ensure_voice_for_play, send_channel_reply, send_channel_reply_with_file,
            user_can_control_message,
        },
        ui_embeds::{
            build_music_panel, build_music_panel_with_card_ref, build_queue_embed, track_card_key,
        },
    },
    music,
    state::{
        format_mm_ss, format_track_duration, parse_seek_input, AppState, MusicCommand,
        SleepTimerAction,
    },
};

#[allow(clippy::too_many_arguments)]
pub(super) async fn handle_music_mention(
    http: &Client,
    state: &Arc<AppState>,
    msg: &Value,
    guild_id: u64,
    channel_id: &str,
    message_id: Option<&str>,
    author_id: Option<u64>,
    author_name: &str,
    cleaned: &str,
    cleaned_lower: &str,
) -> bool {
    // 1. `@Bot play <query>` / `@Bot p <query>`
    if let Some(rest) = cleaned
        .strip_prefix("play ")
        .or_else(|| cleaned.strip_prefix("Play "))
        .or_else(|| cleaned.strip_prefix("PLAY "))
        .or_else(|| cleaned.strip_prefix("p "))
        .or_else(|| cleaned.strip_prefix("P "))
    {
        let query = rest.trim();
        if !ensure_voice_for_play(state, Some(guild_id), author_id) {
            send_channel_reply(
                http,
                state,
                channel_id,
                message_id,
                json!({ "content": "Masuk voice channel dulu atau tag `@Bot #nama-voice` sebelum memutar musik." }),
            )
            .await;
            return true;
        }

        match music::resolve_input(http, state, query, author_name.to_string(), author_id).await {
            Ok(music::ResolvedInput::Single(track)) => {
                let title = track.title.clone();
                let url = track.webpage_url.clone();
                let dur = format_track_duration(track.duration_secs);
                let was_playing = state.current_track().is_some();
                let pos = state.queue_snapshot().len() + 1;
                state.send_music(MusicCommand::Enqueue(track));

                if was_playing {
                    send_channel_reply(
                        http,
                        state,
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
                    tokio::time::sleep(Duration::from_millis(240)).await;
                    let sent = if let Some(png) = music::card::build_or_get_music_card_png(state).await {
                        send_channel_reply_with_file(
                            http,
                            state,
                            channel_id,
                            message_id,
                            build_music_panel_with_card_ref(state),
                            "card.png",
                            png,
                        )
                        .await
                        .map(|ids| (ids, true))
                    } else {
                        None
                    };
                    let (ch, mid, uploaded) = match sent {
                        Some(((c, m), u)) => (c, m, u),
                        None => match send_channel_reply(http, state, channel_id, message_id, build_music_panel(state)).await {
                            Some((c, m)) => (c, m, false),
                            None => (0, 0, false),
                        },
                    };
                    if ch != 0 && mid != 0 {
                        state.set_music_panel_target(ch, mid);
                        if uploaded {
                            if let Some(t) = state.current_track() {
                                state.set_music_panel_card_uploaded(mid, Some(track_card_key(&t)));
                            }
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
                    send_channel_reply(
                        http,
                        state,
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
                    tokio::time::sleep(Duration::from_millis(260)).await;
                    let sent = if let Some(png) = music::card::build_or_get_music_card_png(state).await {
                        send_channel_reply_with_file(
                            http,
                            state,
                            channel_id,
                            message_id,
                            build_music_panel_with_card_ref(state),
                            "card.png",
                            png,
                        )
                        .await
                        .map(|ids| (ids, true))
                    } else {
                        None
                    };
                    let (ch, mid, uploaded) = match sent {
                        Some(((c, m), u)) => (c, m, u),
                        None => match send_channel_reply(http, state, channel_id, message_id, build_music_panel(state)).await {
                            Some((c, m)) => (c, m, false),
                            None => (0, 0, false),
                        },
                    };
                    if ch != 0 && mid != 0 {
                        state.set_music_panel_target(ch, mid);
                        if uploaded {
                            if let Some(t) = state.current_track() {
                                state.set_music_panel_card_uploaded(mid, Some(track_card_key(&t)));
                            }
                        }
                    }
                }
            }
            Err(err) => {
                send_channel_reply(
                    http,
                    state,
                    channel_id,
                    message_id,
                    json!({ "content": format!("❌ {err}") }),
                )
                .await;
            }
        }
        return true;
    }

    // 1b. `@Bot search <query>` / `@Bot cari <query>`
    if let Some(rest) = cleaned
        .strip_prefix("search ")
        .or_else(|| cleaned.strip_prefix("Search "))
        .or_else(|| cleaned.strip_prefix("cari "))
        .or_else(|| cleaned.strip_prefix("Cari "))
    {
        let query = rest.trim();
        match music::lavalink::search_tracks(http, state, query, author_name.to_string(), author_id, 5).await
        {
            Ok(tracks) => {
                let sid = state.cache_search(tracks.clone());
                send_channel_reply(
                    http,
                    state,
                    channel_id,
                    message_id,
                    build_search_panel(sid, query, &tracks),
                )
                .await;
            }
            Err(err) => {
                send_channel_reply(
                    http,
                    state,
                    channel_id,
                    message_id,
                    json!({ "content": format!("❌ {err}") }),
                )
                .await;
            }
        }
        return true;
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
                        http,
                        state,
                        channel_id,
                        message_id,
                        json!({ "content": "Tidak ada lagu yang sedang diputar. Ketik `/lyrics <judul>` atau `@Bot lyrics <judul>`." }),
                    )
                    .await;
                    return true;
                }
            },
        };
        match music::lyrics::fetch_lyrics(http, &query).await {
            Ok(res) => {
                let lid = state.cache_lyrics(res.clone());
                send_channel_reply(
                    http,
                    state,
                    channel_id,
                    message_id,
                    build_lyrics_panel(lid, &res, 0),
                )
                .await;
            }
            Err(err) => {
                send_channel_reply(
                    http,
                    state,
                    channel_id,
                    message_id,
                    json!({ "content": format!("❌ {err}") }),
                )
                .await;
            }
        }
        return true;
    }

    // 1d. `@Bot seek <time>`
    if let Some(rest) = cleaned
        .strip_prefix("seek ")
        .or_else(|| cleaned.strip_prefix("Seek "))
    {
        let Some(cur) = state.current_track() else {
            send_channel_reply(
                http,
                state,
                channel_id,
                message_id,
                json!({ "content": "Tidak ada musik yang sedang diputar." }),
            )
            .await;
            return true;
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
                    http,
                    state,
                    channel_id,
                    message_id,
                    json!({ "content": format!("⏩ Lompat ke durasi **`{}`**!", format_mm_ss(target_secs)) }),
                )
                .await;
            }
            Err(err) => {
                send_channel_reply(
                    http,
                    state,
                    channel_id,
                    message_id,
                    json!({ "content": format!("❌ {err}") }),
                )
                .await;
            }
        }
        return true;
    }

    // 1e. `@Bot timer [minutes]`
    if cleaned_lower == "timer" || cleaned_lower.starts_with("timer ") {
        if let Some((_, arg)) = cleaned.split_once(' ') {
            let a = arg.trim().to_ascii_lowercase();
            if !user_can_control_message(state, guild_id, msg) {
                send_channel_reply(
                    http,
                    state,
                    channel_id,
                    message_id,
                    json!({ "content": "🔒 Perlu izin Owner / Admin / Manage Channels untuk mengatur Sleep Timer." }),
                )
                .await;
                return true;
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
                state.set_sleep_timer(mins.clamp(1, 480), act, author_name.to_string());
            }
        }
        send_channel_reply(http, state, channel_id, message_id, build_timer_panel(state)).await;
        return true;
    }

    // 2. Music quick commands
    match cleaned_lower {
        "skip" | "s" => {
            state.send_music(MusicCommand::Skip);
            send_channel_reply(http, state, channel_id, message_id, json!({ "content": "⏭️ Lagu dilewati." })).await;
            true
        }
        "back" | "prev" => {
            state.send_music(MusicCommand::Back);
            send_channel_reply(http, state, channel_id, message_id, json!({ "content": "⏮️ Memutar lagu sebelumnya." })).await;
            true
        }
        "stop" => {
            state.send_music(MusicCommand::Stop);
            send_channel_reply(http, state, channel_id, message_id, json!({ "content": "⏹️ Musik dihentikan dan antrean dikosongkan." })).await;
            true
        }
        "pause" | "resume" => {
            state.send_music(MusicCommand::TogglePause);
            send_channel_reply(http, state, channel_id, message_id, json!({ "content": "⏯️ Status pause/resume musik diubah." })).await;
            true
        }
        "queue" | "q" => {
            send_channel_reply(http, state, channel_id, message_id, build_queue_embed(state)).await;
            true
        }
        "np" | "music" => {
            let sent = if let Some(png) = music::card::build_or_get_music_card_png(state).await {
                send_channel_reply_with_file(
                    http,
                    state,
                    channel_id,
                    message_id,
                    build_music_panel_with_card_ref(state),
                    "card.png",
                    png,
                )
                .await
                .map(|ids| (ids, true))
            } else {
                None
            };
            let (ch, mid, uploaded) = match sent {
                Some(((c, m), u)) => (c, m, u),
                None => match send_channel_reply(http, state, channel_id, message_id, build_music_panel(state)).await {
                    Some((c, m)) => (c, m, false),
                    None => (0, 0, false),
                },
            };
            if ch != 0 && mid != 0 {
                state.set_music_panel_target(ch, mid);
                if uploaded {
                    if let Some(t) = state.current_track() {
                        state.set_music_panel_card_uploaded(mid, Some(track_card_key(&t)));
                    }
                }
            }
            true
        }
        _ => false,
    }
}
