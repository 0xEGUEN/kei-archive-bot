use std::{sync::Arc, time::Instant};

use reqwest::Client as HttpClient;
use serde_json::{json, Value};

use crate::{
    config::{parse_activity_type, LavalinkNodeConfig, PresenceConfig},
    dashboard::admin_actions,
    discord::slash_commands::reset_and_resync_commands,
    music::{self, lavalink},
    state::{
        format_duration, format_mm_ss, format_track_duration, parse_seek_input, AppState,
        BotCommand, MusicCommand, SleepTimerAction, VoiceStatus,
    },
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
    let position_ms = state.current_position_ms();
    let now_playing = state.current_track().map(|t| {
        json!({
            "title": t.title,
            "author": t.author,
            "url": t.webpage_url,
            "thumbnail": t.thumbnail,
            "duration": format_track_duration(t.duration_secs),
            "duration_secs": t.duration_secs,
            "position_ms": position_ms,
            "position_label": format_mm_ss(position_ms / 1000),
            "requested_by": t.requested_by
        })
    });
    let music_queue: Vec<Value> = state
        .queue_snapshot()
        .into_iter()
        .map(|t| {
            json!({
                "title": t.title,
                "author": t.author,
                "url": t.webpage_url,
                "duration": format_track_duration(t.duration_secs),
                "requested_by": t.requested_by
            })
        })
        .collect();

    let active_node = state.active_lavalink().map(|s| s.name);
    let custom_nodes = state.custom_lavalink_nodes();
    let nodes: Vec<Value> = lavalink::available_nodes(state)
        .into_iter()
        .map(|n| {
            let is_custom = custom_nodes
                .iter()
                .any(|c| c.host.eq_ignore_ascii_case(&n.host) && c.port == n.port);
            json!({
                "name": n.name,
                "host": n.host,
                "port": n.port,
                "secure": n.secure,
                "is_custom": is_custom
            })
        })
        .collect();

    let sleep_timer = state.get_sleep_timer().map(|t| {
        let now = Instant::now();
        let remaining_secs = t.expires_at.saturating_duration_since(now).as_secs();
        json!({
            "remaining_secs": remaining_secs,
            "remaining_label": format_duration(remaining_secs),
            "action": match t.action {
                SleepTimerAction::LeaveVoice => "leave",
                SleepTimerAction::StopMusic => "stop",
            },
            "set_by": t.set_by
        })
    });

    let playlists: Vec<Value> = state
        .list_playlists()
        .into_iter()
        .map(|p| {
            let preview: Vec<String> = p.tracks.iter().take(3).map(|t| t.title.clone()).collect();
            json!({
                "name": p.name,
                "saved_by": p.saved_by,
                "track_count": p.tracks.len(),
                "preview": preview
            })
        })
        .collect();

    let (ai_status_kind, ai_status_label) = crate::ai::status_summary(state);
    let (ai_mem_channels, ai_mem_messages) = state.ai_memory_counts();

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
        "volume": state.volume_percent(),
        "audio_filter": state.audio_filter(),
        "loop_mode": state.loop_mode_label(),
        "autoplay": state.is_autoplay(),
        "has_history": state.has_history(),
        "now_playing": now_playing,
        "music_queue": music_queue,
        "lavalink": {
            "active_node": active_node,
            "voice_connected": state.is_lavalink_voice_connected(),
            "ping_ms": state.lavalink_ping_ms(),
            "custom_count": custom_nodes.len(),
            "nodes": nodes
        },
        "sleep_timer": sleep_timer,
        "playlists": playlists,
        "settings": {
            "public_controls": state.is_public_controls(),
            "auto_leave_empty": state.auto_leave_empty()
        },
        "maintenance": admin_actions::build_maintenance_json(state),
        "ai": {
            "has_api_key": state.config.ai.api_key.is_some(),
            "enabled": state.is_ai_enabled(),
            "status_kind": ai_status_kind,
            "status_label": ai_status_label,
            "provider": state.config.ai.provider_name,
            "model": state.ai_model(),
            "system_prompt": state.ai_system_prompt(),
            "channel_id": state.ai_channel_id().map(|v| v.to_string()),
            "memory_channels": ai_mem_channels,
            "memory_messages": ai_mem_messages
        },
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

pub fn handle_action(
    state: &Arc<AppState>,
    http: &HttpClient,
    req_json: &Value,
) -> Result<String, String> {
    let action = req_json.get("action").and_then(Value::as_str).unwrap_or("");
    if let Some(res) = admin_actions::handle_action(state, action) {
        return res;
    }
    match action {
        "join" => {
            state.send_cmd(BotCommand::JoinOrReconnect);
            Ok("Meminta bot untuk join / reconnect...".to_string())
        }
        "leave" => {
            state.send_cmd(BotCommand::Leave(None));
            Ok("Bot keluar dari voice (mode jeda).".to_string())
        }
        "mute" => {
            state.send_cmd(BotCommand::ToggleMute);
            Ok("Status mute diubah.".to_string())
        }
        "deaf" => {
            state.send_cmd(BotCommand::ToggleDeaf);
            Ok("Status deafen diubah.".to_string())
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
                    Ok("Berpindah voice channel...".to_string())
                }
                (None, Some(_)) => {
                    Err("Server (Guild) untuk channel tersebut tidak ditemukan.".to_string())
                }
                _ => Err("channel_id harus berupa angka valid.".to_string()),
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
                Err("Masukkan judul lagu atau link YouTube / Spotify.".to_string())
            } else if state.target().is_none() {
                Err("Pilih voice channel dulu sebelum memutar musik.".to_string())
            } else {
                if state.is_paused() {
                    state.send_cmd(BotCommand::JoinOrReconnect);
                }
                let st_c = Arc::clone(state);
                let http_c = http.clone();
                tokio::spawn(async move {
                    st_c.log(format!("[Music] Searching via Web UI: {query}"));
                    match music::resolve_input(&http_c, &st_c, &query, "Web UI".to_string(), None)
                        .await
                    {
                        Ok(music::ResolvedInput::Single(track)) => {
                            st_c.log(format!("[Music] Queued: {}", track.title));
                            st_c.send_music(MusicCommand::Enqueue(track));
                        }
                        Ok(music::ResolvedInput::Playlist { name, tracks }) => {
                            st_c.log(format!(
                                "[Music] Queued {} track(s) from '{name}'",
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
                Ok("Memproses lagu / playlist (YouTube, YT Music, Spotify)... pantau di Now Playing / Log.".to_string())
            }
        }
        "music_pause" => {
            state.send_music(MusicCommand::TogglePause);
            Ok("Status pause/resume musik diubah.".to_string())
        }
        "music_back" => {
            state.send_music(MusicCommand::Back);
            Ok("Memutar ulang lagu sebelumnya.".to_string())
        }
        "music_skip" => {
            state.send_music(MusicCommand::Skip);
            Ok("Melewati lagu saat ini.".to_string())
        }
        "music_stop" => {
            state.send_music(MusicCommand::Stop);
            Ok("Musik dihentikan dan antrean dikosongkan.".to_string())
        }
        "music_shuffle" => {
            state.send_music(MusicCommand::Shuffle);
            Ok("Antrean lagu diacak.".to_string())
        }
        "music_loop" => {
            state.send_music(MusicCommand::CycleLoop);
            Ok("Mode loop diubah.".to_string())
        }
        "music_autoplay" => {
            state.send_music(MusicCommand::ToggleAutoplay);
            Ok("Status AutoPlay diubah.".to_string())
        }
        "music_volume" => {
            let vol = req_json
                .get("volume")
                .and_then(Value::as_u64)
                .ok_or_else(|| "Nilai volume tidak valid.".to_string())?;
            let clamped = vol.clamp(10, 150) as u16;
            state.send_music(MusicCommand::SetVolume(clamped));
            Ok(format!("Volume diatur ke {clamped}%."))
        }
        "music_seek" => {
            if state.current_track().is_none() {
                return Err("Tidak ada lagu yang sedang diputar.".to_string());
            }
            if let Some(pos_ms) = req_json.get("position_ms").and_then(Value::as_u64) {
                state.send_music(MusicCommand::Seek(pos_ms));
                return Ok(format!("Melompat ke {}.", format_mm_ss(pos_ms / 1000)));
            }
            if let Some(time_str) = req_json.get("time").and_then(Value::as_str) {
                let (is_rel, secs) = parse_seek_input(time_str)?;
                if is_rel {
                    state.send_music(MusicCommand::SeekRelative(secs.saturating_mul(1000)));
                    return Ok(format!("Seek relatif {secs:+} detik."));
                } else {
                    let target_ms = (secs.max(0) as u64).saturating_mul(1000);
                    state.send_music(MusicCommand::Seek(target_ms));
                    return Ok(format!("Melompat ke {}.", format_mm_ss(target_ms / 1000)));
                }
            }
            Err("Masukkan position_ms atau time yang valid.".to_string())
        }
        "music_seek_rel" => {
            if state.current_track().is_none() {
                return Err("Tidak ada lagu yang sedang diputar.".to_string());
            }
            let delta = req_json
                .get("delta_secs")
                .and_then(Value::as_i64)
                .ok_or_else(|| "delta_secs tidak valid.".to_string())?
                .clamp(-86_400, 86_400);
            state.send_music(MusicCommand::SeekRelative(delta.saturating_mul(1000)));
            Ok(format!("Seek {delta:+} detik."))
        }
        "music_filter" => {
            let preset = req_json
                .get("filter")
                .and_then(Value::as_str)
                .unwrap_or("off")
                .to_string();
            let norm = state.set_audio_filter(&preset);
            state.send_music(MusicCommand::SetFilter(norm.clone()));
            Ok(if norm == "off" {
                "Filter audio dimatikan (normal).".to_string()
            } else {
                format!("Filter audio aktif: {norm}.")
            })
        }
        "music_remove" => {
            let idx = req_json
                .get("index")
                .and_then(Value::as_u64)
                .and_then(|v| usize::try_from(v).ok())
                .ok_or_else(|| "Index antrean tidak valid.".to_string())?;
            if idx >= state.queue_snapshot().len() {
                return Err("Urutan antrean tidak ditemukan.".to_string());
            }
            state.send_music(MusicCommand::RemoveAt(idx));
            Ok(format!("Menghapus lagu urutan #{} dari antrean.", idx + 1))
        }
        "node_switch" => {
            let node = req_json
                .get("node")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from);
            let msg = match &node {
                Some(name) => format!("Berpindah ke node Lavalink '{name}'..."),
                None => "Mencari & berpindah otomatis ke node Lavalink terbaik...".to_string(),
            };
            state.log(format!("[Web UI] {msg}"));
            state.request_lavalink_node(node);
            Ok(msg)
        }
        "node_add" => {
            let raw_host = req_json
                .get("host")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let stripped = raw_host
                .split("://")
                .last()
                .unwrap_or(raw_host)
                .trim_end_matches('/')
                .to_string();
            if stripped.is_empty()
                || stripped.contains('/')
                || stripped.contains('@')
                || stripped.contains(':')
                || stripped.chars().any(char::is_whitespace)
            {
                return Err("Host Lavalink tidak valid (masukkan hostname/IP tanpa port atau path).".to_string());
            }
            let host = stripped;
            let port = req_json
                .get("port")
                .and_then(|v| {
                    v.as_u64()
                        .and_then(|n| u16::try_from(n).ok())
                        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<u16>().ok()))
                })
                .filter(|&p| p > 0)
                .ok_or_else(|| "Port Lavalink harus angka valid (1-65535).".to_string())?;
            let password = req_json
                .get("password")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if password.is_empty() {
                return Err("Password Lavalink tidak boleh kosong.".to_string());
            }
            let secure = req_json
                .get("secure")
                .and_then(Value::as_bool)
                .unwrap_or(port == 443);
            let raw_name = req_json
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let name: String = if raw_name.is_empty() {
                format!("custom-{host}:{port}").chars().take(60).collect()
            } else {
                raw_name.chars().take(40).collect()
            };
            state.add_custom_lavalink_node(LavalinkNodeConfig {
                name: name.clone(),
                host: host.clone(),
                port,
                password,
                secure,
            });
            state.request_lavalink_node(Some(name.clone()));
            state.log(format!(
                "[Web UI] Added custom Lavalink node '{name}' ({host}:{port}, ssl={secure})"
            ));
            Ok(format!(
                "Node kustom '{name}' disimpan & mencoba terhubung..."
            ))
        }
        "node_clear_custom" => {
            let removed = state.clear_custom_lavalink_nodes();
            Ok(format!("Menghapus {removed} custom Lavalink node."))
        }
        "playlist_save" => {
            let name = req_json
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let (saved_name, count) = state.save_current_playlist(name, "Web UI".to_string())?;
            state.log(format!(
                "[Web UI] Saved playlist '{saved_name}' ({count} tracks)"
            ));
            Ok(format!("Playlist '{saved_name}' disimpan ({count} lagu)."))
        }
        "playlist_load" => {
            let name = req_json
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if state.target().is_none() {
                return Err("Pilih voice channel dulu sebelum memutar playlist.".to_string());
            }
            let pl = state
                .get_playlist_by_name(name)
                .ok_or_else(|| format!("Playlist '{name}' tidak ditemukan."))?;
            if state.is_paused() {
                state.send_cmd(BotCommand::JoinOrReconnect);
            }
            let count = pl.tracks.len();
            for st in pl.tracks {
                state.send_music(MusicCommand::Enqueue(
                    st.to_runtime_track("Web UI".to_string(), None),
                ));
            }
            state.log(format!(
                "[Web UI] Loaded playlist '{}' ({count} tracks)",
                pl.name
            ));
            Ok(format!(
                "Memuat playlist '{}' ({count} lagu) ke antrean.",
                pl.name
            ))
        }
        "playlist_delete" => {
            let name = req_json
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if state.delete_playlist(name) {
                state.log(format!("[Web UI] Deleted playlist '{name}'"));
                Ok(format!("Playlist '{name}' dihapus."))
            } else {
                Err(format!("Playlist '{name}' tidak ditemukan."))
            }
        }
        "timer_set" => {
            let minutes = req_json
                .get("minutes")
                .and_then(Value::as_u64)
                .filter(|&m| (1..=480).contains(&m))
                .ok_or_else(|| "Durasi timer harus antara 1 sampai 480 menit.".to_string())?;
            let action_str = req_json
                .get("timer_action")
                .and_then(Value::as_str)
                .unwrap_or("leave");
            let timer_action = if action_str == "stop" {
                SleepTimerAction::StopMusic
            } else {
                SleepTimerAction::LeaveVoice
            };
            state.set_sleep_timer(minutes, timer_action, "Web UI".to_string());
            let label = match timer_action {
                SleepTimerAction::LeaveVoice => "Keluar Voice & Stop Musik",
                SleepTimerAction::StopMusic => "Stop Musik (Tetap di Voice)",
            };
            state.log(format!("[Web UI] Sleep timer set: {minutes}m ({label})"));
            Ok(format!("Sleep timer dipasang: {minutes} menit ({label})."))
        }
        "timer_cancel" => {
            if state.clear_sleep_timer() {
                state.log("[Web UI] Sleep timer dibatalkan.");
                Ok("Sleep timer dibatalkan.".to_string())
            } else {
                Err("Tidak ada sleep timer yang aktif.".to_string())
            }
        }
        "toggle_public_controls" => {
            let on = state.toggle_public_controls();
            state.log(format!(
                "[Web UI] Public controls: {}",
                if on { "ON" } else { "OFF" }
            ));
            Ok(format!(
                "Public Controls sekarang: {}.",
                if on { "Aktif (Semua Member)" } else { "Hanya Admin/Owner" }
            ))
        }
        "toggle_auto_leave" => {
            let on = state.toggle_auto_leave_empty();
            state.log(format!(
                "[Web UI] Auto-leave empty: {}",
                if on { "ON" } else { "OFF" }
            ));
            Ok(format!(
                "Mode Voice: {}.",
                if on { "Auto-Leave saat sepi" } else { "Always-On 24/7" }
            ))
        }
        "ai_toggle" => {
            if state.config.ai.api_key.is_none() {
                return Err(
                    "AI_API_KEY belum diisi di .env (fitur AI masih dalam tahap pengembangan)."
                        .to_string(),
                );
            }
            let next = state.set_ai_enabled(!state.is_ai_enabled());
            state.log(format!(
                "[Web UI] AI Chat: {}",
                if next { "ON" } else { "OFF" }
            ));
            Ok(format!(
                "AI Chat sekarang: {}.",
                if next { "Aktif" } else { "Dimatikan" }
            ))
        }
        "ai_config" => {
            if let Some(model) = req_json.get("model").and_then(Value::as_str) {
                state.set_ai_model(model);
            }
            if let Some(prompt) = req_json.get("system_prompt").and_then(Value::as_str) {
                state.set_ai_system_prompt(prompt);
            }
            if let Some(ch_raw) = req_json.get("channel_id").and_then(Value::as_str) {
                let trimmed = ch_raw.trim();
                if trimmed.is_empty() {
                    state.set_ai_channel_id(None);
                } else if let Ok(cid) = trimmed.parse::<u64>() {
                    state.set_ai_channel_id(Some(cid));
                } else {
                    return Err("AI Channel ID harus berupa angka valid atau kosong.".to_string());
                }
            }
            state.log(format!(
                "[Web UI] Updated AI config (model={}, channel={:?}).",
                state.ai_model(),
                state.ai_channel_id()
            ));
            Ok("Pengaturan AI Chat berhasil disimpan!".to_string())
        }
        "ai_clear_memory" => {
            let cleared = state.clear_all_ai_memory();
            state.log(format!("[Web UI] Cleared AI memory ({cleared} messages)."));
            Ok(format!("Memori AI dibersihkan ({cleared} pesan dihapus)."))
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
                        .filter(|n| matches!(*n, 0 | 2 | 3 | 4 | 5))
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
            Ok("Status bot berhasil diperbarui!".to_string())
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
            Ok("Mereset global command & menyinkronkan ulang slash command di semua server..."
                .to_string())
        }
        _ => Err("Aksi tidak dikenal.".to_string()),
    }
}
