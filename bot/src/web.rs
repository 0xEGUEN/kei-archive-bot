use std::sync::Arc;

use reqwest::Client as HttpClient;
use serde_json::{json, Value};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::watch,
};

use crate::{
    discord_ui, music,
    state::{
        format_duration, format_track_duration, parse_activity_type, AppState, BotCommand,
        MusicCommand, PresenceConfig, VoiceStatus,
    },
};

const DASHBOARD_HTML: &str = include_str!("dashboard.html");
const MAX_REQUEST_BYTES: usize = 16 * 1024;
// VIEW_CHANNEL (1<<10) | SEND_MESSAGES (1<<11) | EMBED_LINKS (1<<14) | CONNECT (1<<20) | SPEAK (1<<21)
const INVITE_PERMISSIONS: u64 = (1 << 10) | (1 << 11) | (1 << 14) | (1 << 20) | (1 << 21);

fn build_invite_url(state: &AppState) -> Option<String> {
    let app_id = state.application_id.read().ok().and_then(|g| *g)?;
    Some(format!(
        "https://discord.com/oauth2/authorize?client_id={app_id}&permissions={INVITE_PERMISSIONS}&scope=bot%20applications.commands"
    ))
}

pub fn spawn_web_server(
    state: Arc<AppState>,
    http: HttpClient,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    if !state.config.web_enabled {
        state.log("[Web UI] Disabled via WEB_ENABLED=false.");
        return;
    }

    let port = state.config.web_port;
    tokio::spawn(async move {
        let addr = format!("0.0.0.0:{port}");
        let listener = match TcpListener::bind(&addr).await {
            Ok(l) => {
                state.log(format!("[Web UI] Dashboard listening on http://{addr}"));
                l
            }
            Err(err) => {
                state.log_err(format!("[Web UI] Failed to bind {addr}: {err}"));
                return;
            }
        };

        loop {
            tokio::select! {
                changed = shutdown_rx.changed() => {
                    if changed.is_err() || *shutdown_rx.borrow() {
                        break;
                    }
                }
                accepted = listener.accept() => {
                    if let Ok((stream, _)) = accepted {
                        let st = Arc::clone(&state);
                        let http_c = http.clone();
                        tokio::spawn(async move {
                            let _ = handle_client(stream, st, http_c).await;
                        });
                    }
                }
            }
        }
    });
}

async fn handle_client(
    mut stream: TcpStream,
    state: Arc<AppState>,
    http: HttpClient,
) -> Result<(), String> {
    let mut buf = Vec::with_capacity(2048);
    let mut tmp = [0u8; 1024];

    let header_end = loop {
        let n = stream
            .read(&mut tmp)
            .await
            .map_err(|e| format!("read error: {e}"))?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = find_subslice(&buf, b"\r\n\r\n") {
            break pos + 4;
        }
        if buf.len() > MAX_REQUEST_BYTES {
            write_response(&mut stream, "413 Payload Too Large", "text/plain", b"Too large").await;
            return Ok(());
        }
    };

    let header_str = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let mut lines = header_str.lines();
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let raw_path = parts.next().unwrap_or("/");
    let path = raw_path.split('?').next().unwrap_or("/").to_string();

    let mut content_length: usize = 0;
    let mut auth_header: Option<String> = None;

    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            if key == "content-length" {
                content_length = val.parse().unwrap_or(0);
            } else if key == "x-dashboard-password" {
                auth_header = Some(val.to_string());
            }
        }
    }

    if content_length > MAX_REQUEST_BYTES {
        write_response(&mut stream, "413 Payload Too Large", "text/plain", b"Too large").await;
        return Ok(());
    }

    while buf.len() < header_end + content_length {
        let n = stream
            .read(&mut tmp)
            .await
            .map_err(|e| format!("body read error: {e}"))?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }

    let body_slice = &buf[header_end..buf.len().min(header_end + content_length)];

    match (method.as_str(), path.as_str()) {
        ("GET", "/") | ("GET", "/index.html") => {
            write_response(
                &mut stream,
                "200 OK",
                "text/html; charset=utf-8",
                DASHBOARD_HTML.as_bytes(),
            )
            .await;
        }
        ("GET", "/health") => {
            write_response(&mut stream, "200 OK", "text/plain; charset=utf-8", b"ok").await;
        }
        ("GET", "/invite") => {
            if let Some(url) = build_invite_url(&state) {
                let header = format!(
                    "HTTP/1.1 302 Found\r\nLocation: {url}\r\nContent-Length: 0\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n"
                );
                let _ = stream.write_all(header.as_bytes()).await;
                let _ = stream.flush().await;
            } else {
                write_response(
                    &mut stream,
                    "503 Service Unavailable",
                    "text/plain; charset=utf-8",
                    b"Bot is still starting up, please retry in a moment.",
                )
                .await;
            }
        }
        ("GET", "/api/status") => {
            let payload = build_status_json(&state);
            write_response(
                &mut stream,
                "200 OK",
                "application/json; charset=utf-8",
                payload.to_string().as_bytes(),
            )
            .await;
        }
        ("POST", "/api/action") => {
            if let Some(ref expected_pw) = state.config.web_password {
                if auth_header.as_deref() != Some(expected_pw.as_str()) {
                    let err = json!({ "error": "Password salah atau belum diisi (WEB_PASSWORD)." });
                    write_response(
                        &mut stream,
                        "401 Unauthorized",
                        "application/json; charset=utf-8",
                        err.to_string().as_bytes(),
                    )
                    .await;
                    return Ok(());
                }
            }

            let Ok(req_json) = serde_json::from_slice::<Value>(body_slice) else {
                let err = json!({ "error": "JSON tidak valid." });
                write_response(
                    &mut stream,
                    "400 Bad Request",
                    "application/json; charset=utf-8",
                    err.to_string().as_bytes(),
                )
                .await;
                return Ok(());
            };

            let action = req_json.get("action").and_then(Value::as_str).unwrap_or("");
            let response = match action {
                "join" => {
                    state.send_cmd(BotCommand::JoinOrReconnect);
                    Ok("Meminta bot untuk join / reconnect...")
                }
                "leave" => {
                    state.send_cmd(BotCommand::Leave);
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
                        Err("Masukkan judul lagu atau link YouTube.")
                    } else if state.target().is_none() {
                        Err("Pilih voice channel dulu sebelum memutar musik.")
                    } else {
                        if state.is_paused() {
                            state.send_cmd(BotCommand::JoinOrReconnect);
                        }
                        let st_c = Arc::clone(&state);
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
                    let st_c = Arc::clone(&state);
                    let http_c = http.clone();
                    tokio::spawn(async move {
                        match discord_ui::reset_and_resync_commands(&http_c, &st_c, None).await {
                            Ok(n) => st_c.log(format!(
                                "[Admin] Slash commands reset & re-synced across {n} guild(s)."
                            )),
                            Err(err) => st_c.log_err(format!("[Admin] Reset commands error: {err}")),
                        }
                    });
                    Ok("Mereset global command & menyinkronkan ulang slash command di semua server...")
                }
                _ => Err("Aksi tidak dikenal."),
            };

            match response {
                Ok(msg) => {
                    let ok = json!({ "ok": true, "message": msg });
                    write_response(
                        &mut stream,
                        "200 OK",
                        "application/json; charset=utf-8",
                        ok.to_string().as_bytes(),
                    )
                    .await;
                }
                Err(msg) => {
                    let err = json!({ "error": msg });
                    write_response(
                        &mut stream,
                        "400 Bad Request",
                        "application/json; charset=utf-8",
                        err.to_string().as_bytes(),
                    )
                    .await;
                }
            }
        }
        _ => {
            write_response(&mut stream, "404 Not Found", "text/plain; charset=utf-8", b"Not Found")
                .await;
        }
    }

    Ok(())
}

fn build_status_json(state: &AppState) -> Value {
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

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

async fn write_response(stream: &mut TcpStream, status: &str, content_type: &str, body: &[u8]) {
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(header.as_bytes()).await;
    let _ = stream.write_all(body).await;
    let _ = stream.flush().await;
}
