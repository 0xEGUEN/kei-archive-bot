use std::sync::Arc;

use reqwest::Client as HttpClient;
use serde_json::{json, Value};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::watch,
};

use crate::{dashboard::routes, state::AppState};

const DASHBOARD_HTML: &str = include_str!("index.html");
const MAX_REQUEST_BYTES: usize = 16 * 1024;

pub fn spawn_dashboard_server(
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
            if let Some(url) = routes::build_invite_url(&state) {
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
            let payload = routes::build_status_json(&state);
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

            match routes::handle_action(&state, &http, &req_json) {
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
            write_response(
                &mut stream,
                "404 Not Found",
                "text/plain; charset=utf-8",
                b"Not Found",
            )
            .await;
        }
    }

    Ok(())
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
