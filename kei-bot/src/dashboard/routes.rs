use std::sync::Arc;

use reqwest::Client as HttpClient;
use serde_json::{json, Value};

use crate::{
    config::{parse_activity_type, PresenceConfig},
    discord::slash_commands::reset_and_resync_commands,
    music,
    state::{format_duration, format_track_duration, AppState, BotCommand, MusicCommand, VoiceStatus},
};

// VIEW_CHANNEL (1<<10) | SEND_MESSAGES (1<<11) | EMBED_LINKS (1<<14) | CONNECT (1<<20) | SPEAK (1<<21)
const INVITE_PERMISSIONS: u64 = (1 << 10) | (1 << 11) | (1 << 14) | (1 << 20) | (1 << 21);

pub fn build_invite_url(state: &AppState) -> Option<String> {
    let app_id = state.application_id.read().ok().and_then(|g| *g)?;
    Some(format!(
        "https://discord.com/oauth2/authorize?client_id={app_id}&permissions={INVITE_PERMISSIONS}&scope=bot%20applications.commands"
    ))
}

pub fn build_status_json(state: &AppState) -> Value {
    let guild_id = state.guild_id();
    let channel_id = state.channel_id();
    let bot_username = state
        .bot_username
        .read()
        .map(|s| s.clone())
        .unwrap_or_else(|_| "bot".to_string());

    let (status_kind, status_label, endpoint, dave_version) = match state.get_status() {
        VoiceStatus::Idle => (
            "paused",
            "Standby (Belum Pilih Channel)".to_string(),
            None,
            None,
        ),
        VoiceStatus::Connected {
            endpoint,
            dave_version,
        } => (
            "connected",
            "Connected (Always-On)".to_string(),
            Some(endpoint),
            Some(dave_version),
        ),
        VoiceStatus::Connecting => ("connecting", "Connecting...".to_string(), None, None),
        VoiceStatus::Paused => ("paused", "Paused (Left Voice)".to_string(), None, None),
        VoiceStatus::Disconnected { reason } => {
            ("disconnected", format!("Disconnected: {reason}"), None, None)
        }
    };

    let channels: Vec<Value> = state
        .all_voice_channels()
        .into_iter()
        .map(|(gname, c)| {
            json!({
                "guild_id": c.guild_id.to_string(),
                "guild_name": gname,
                "id": c.id.to_string(),
                "name": c.name,
                "kind": c.kind
            })
        })
        .collect();

    let logs: Vec<String> = state
        .logs
        .read()
        .map(|q| q.iter().cloned().collect())
        .unwrap_or_default();

    let channel_name = match (guild_id, channel_id) {
        (Some(g), Some(c)) => state.channel_name(g, c),
        _ => None,
    };

    let guild_count = state.guild_names.read().map(|m| m.len()).unwrap_or(0);
    let invite_url = build_invite_url(state);
    let presence = state.get_presence();
    let now_playing = state.current_track().map(|t| {
        json!({
            "title": t.title,
            "author": t.author,
            "url": t.webpage_url,
            "duration": format_track_duration(t.duration_secs),
            "requested_by": t.requested_by
        })
    });
    let music_queue: Vec<Value> = state
        .queue_snapshot()
        .into_iter()
        .map(|t| {
            json!({
                "title": t.title,
                "url": t.webpage_url,
                "duration": format_track_duration(t.duration_secs),
                "requested_by": t.requested_by
            })
        })
        .collect();

    json!({
        "bot_username": bot_username,
        "guild_id": guild_id.map(|v| v.to_string()),
        "guild_count": guild_count,
        "invite_url": invite_url,
        "channel_id": channel_id.map(|v| v.to_string()),
        "channel_name": channel_name,
        "has_target": state.target().is_some(),
        "status_kind": status_kind,
        "status_label": status_label,
        "endpoint": endpoint,
        "dave_version": dave_version,
        "self_mute": state.is_muted(),
        "self_deaf": state.is_deafened(),
        "paused": state.is_paused(),
        "music_paused": state.is_music_paused(),
        "loop_mode": state.loop_mode_label(),
        "autoplay": state.is_autoplay(),
        "has_history": state.has_history(),
        "now_playing": now_playing,
        "music_queue": music_queue,
        "presence": {
            "online_status": presence.online_status,
            "activity_type": presence.activity_type,
            "activity_text": presence.activity_text
        },
        "uptime": format_duration(state.uptime_secs()),
        "ping_ms": state.ping_ms(),
        "auth_required": state.config.web_password.is_some(),
        "voice_channels": channels,
        "logs": logs
    })
}

pub fn handle_action(state: &Arc<AppState>, http: &HttpClient, req_json: &Value) -> Result<&'static str, &'static str> {
    let action = req_json.get("action").and_then(Value::as_str).unwrap_or("");
    match action {
        "join" => {
            state.send_cmd(BotCommand::JoinOrReconnect);
            Ok("Meminta bot untuk join / reconnect...")
        }
        "leave" => {
            state.send_cmd(BotCommand::Leave(None));
            Ok("Bot keluar dari voice (mode jeda).")
        }
        "mute" => {
            state.send_cmd(BotCommand::ToggleMute);
            Ok("Status mute diubah.")
        }
        "deaf" => {
            state.send_cmd(BotCommand::ToggleDeaf);
            Ok("Status deafen diubah.")
        }
        "channel" => {
            let ch_opt = req_json
                .get("channel_id")
                .and_then(Value::as_str)
                .and_then(|s| s.trim().parse::<u64>().ok());
            let gid_opt = req_json
                .get("guild_id")
                .and_then(Value::as_str)
                .and_then(|s| s.trim().parse::<u64>().ok())
                .or_else(|| ch_opt.and_then(|cid| state.find_voice_channel_guild(cid)))
                .or_else(|| state.guild_id());
            match (gid_opt, ch_opt) {
                (Some(gid), Some(ch_id)) => {
                    state.send_cmd(BotCommand::SetTarget {
                        guild_id: gid,
                        channel_id: ch_id,
                    });
                    Ok("Berpindah voice channel...")
                }
                (None, Some(_)) => Err("Server (Guild) untuk channel tersebut tidak ditemukan."),
                _ => Err("channel_id harus berupa angka valid."),
            }
        }
        "play" => {
            let query = req_json
                .get("query")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if query.is_empty() {
                Err("Masukkan judul lagu atau link YouTube / Spotify.")
            } else if state.target().is_none() {
                Err("Pilih voice channel dulu sebelum memutar musik.")
            } else {
                if state.is_paused() {
                    state.send_cmd(BotCommand::JoinOrReconnect);
                }
                let st_c = Arc::clone(state);
                let http_c = http.clone();
                tokio::spawn(async move {
                    st_c.log(format!("[Music] Searching via Web UI: {query}"));
                    match music::resolve_input(&http_c, &st_c, &query, "Web UI".to_string(), None).await {
                        Ok(music::ResolvedInput::Single(track)) => {
                            st_c.log(format!("[Music] Queued: {}", track.title));
                            st_c.send_music(MusicCommand::Enqueue(track));
                        }
                        Ok(music::ResolvedInput::Playlist { name, tracks }) => {
                            st_c.log(format!(
                                "[Music] Queued {} track(s) from Spotify '{name}'",
                                tracks.len()
                            ));
                            for track in tracks {
                                st_c.send_music(MusicCommand::Enqueue(track));
                            }
                        }
                        Err(err) => {
                            st_c.log_err(format!("[Music] {err}"));
                        }
                    }
                });
                Ok("Memproses lagu / playlist (YouTube, YT Music, Spotify)... pantau di Now Playing / Log.")
            }
        }
        "music_pause" => {
            state.send_music(MusicCommand::TogglePause);
            Ok("Status pause/resume musik diubah.")
        }
        "music_back" => {
            state.send_music(MusicCommand::Back);
            Ok("Memutar ulang lagu sebelumnya.")
        }
        "music_skip" => {
            state.send_music(MusicCommand::Skip);
            Ok("Melewati lagu saat ini.")
        }
        "music_stop" => {
            state.send_music(MusicCommand::Stop);
            Ok("Musik dihentikan dan antrean dikosongkan.")
        }
        "music_shuffle" => {
            state.send_music(MusicCommand::Shuffle);
            Ok("Antrean lagu diacak.")
        }
        "music_loop" => {
            state.send_music(MusicCommand::CycleLoop);
            Ok("Mode loop diubah.")
        }
        "music_autoplay" => {
            state.send_music(MusicCommand::ToggleAutoplay);
            Ok("Status AutoPlay diubah.")
        }
        "presence" => {
            let current = state.get_presence();
            let online_status = req_json
                .get("online_status")
                .and_then(Value::as_str)
                .filter(|s| matches!(*s, "online" | "idle" | "dnd" | "invisible"))
                .map(String::from)
                .unwrap_or(current.online_status);
            let activity_type = req_json
                .get("activity_type")
                .and_then(|v| {
                    v.as_u64()
                        .map(|n| n as u8)
                        .or_else(|| v.as_str().map(parse_activity_type))
                })
                .unwrap_or(current.activity_type);
            let activity_text = req_json
                .get("activity_text")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_string())
                .unwrap_or(current.activity_text);

            state.send_cmd(BotCommand::UpdatePresence(PresenceConfig {
                online_status,
                activity_type,
                activity_text,
            }));
            Ok("Status bot berhasil diperbarui!")
        }
        "reset_commands" => {
            let st_c = Arc::clone(state);
            let http_c = http.clone();
            tokio::spawn(async move {
                match reset_and_resync_commands(&http_c, &st_c, None).await {
                    Ok(n) => st_c.log(format!(
                        "[Admin] Slash commands reset & re-synced across {n} guild(s)."
                    )),
                    Err(err) => st_c.log_err(format!("[Admin] Reset commands error: {err}")),
                }
            });
            Ok("Mereset global command & menyinkronkan ulang slash command di semua server...")
        }
        _ => Err("Aksi tidak dikenal."),
    }
}
