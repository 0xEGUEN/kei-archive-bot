use std::sync::Arc;

use serde_json::{json, Value};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::watch,
};

use crate::state::{format_duration, AppState, BotCommand, VoiceStatus};

const DASHBOARD_HTML: &str = include_str!("dashboard.html");
const MAX_REQUEST_BYTES: usize = 16 * 1024;

pub fn spawn_web_server(state: Arc<AppState>, mut shutdown_rx: watch::Receiver<bool>) {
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
                        tokio::spawn(async move {
                            let _ = handle_client(stream, st).await;
                        });
                    }
                }
            }
        }
    });
}

async fn handle_client(mut stream: TcpStream, state: Arc<AppState>) -> Result<(), String> {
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
                    match ch_opt {
                        Some(ch_id) => {
                            state.send_cmd(BotCommand::SetChannel(ch_id));
                            Ok("Berpindah voice channel...")
                        }
                        None => Err("channel_id harus berupa angka valid."),
                    }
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
    let channel_id = state.channel_id();
    let bot_username = state
        .bot_username
        .read()
        .map(|s| s.clone())
        .unwrap_or_else(|_| "bot".to_string());

    let (status_kind, status_label, endpoint, dave_version) = match state.get_status() {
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
        .voice_channels
        .read()
        .map(|list| {
            list.iter()
                .map(|c| {
                    json!({
                        "id": c.id.to_string(),
                        "name": c.name,
                        "kind": c.kind
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let logs: Vec<String> = state
        .logs
        .read()
        .map(|q| q.iter().cloned().collect())
        .unwrap_or_default();

    json!({
        "bot_username": bot_username,
        "guild_id": state.config.guild_id.to_string(),
        "channel_id": channel_id.to_string(),
        "channel_name": state.channel_name(channel_id),
        "status_kind": status_kind,
        "status_label": status_label,
        "endpoint": endpoint,
        "dave_version": dave_version,
        "self_mute": state.is_muted(),
        "self_deaf": state.is_deafened(),
        "paused": state.is_paused(),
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
