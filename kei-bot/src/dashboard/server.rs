use std::{
    collections::HashMap,
    net::IpAddr,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use reqwest::Client as HttpClient;
use serde_json::{json, Value};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{watch, Semaphore},
    time::timeout,
};

use crate::{dashboard::routes, state::AppState};

const DASHBOARD_HTML: &str = include_str!("web/index.html");
const DASHBOARD_CSS: &str = include_str!("web/styles.css");
const JS_CORE: &str = include_str!("web/js/core.js");
const JS_MUSIC: &str = include_str!("web/js/music.js");
const JS_ADMIN_AI: &str = include_str!("web/js/admin_ai.js");
const JS_STATUS: &str = include_str!("web/js/status.js");
const MAX_REQUEST_BYTES: usize = 64 * 1024;
const MAX_CONCURRENT_CONNS: usize = 64;
const IO_TIMEOUT: Duration = Duration::from_secs(8);
const AUTH_WINDOW: Duration = Duration::from_secs(60);
const MAX_AUTH_FAILURES: u32 = 8;

#[derive(Default)]
struct AuthRateLimiter {
    attempts: Mutex<HashMap<IpAddr, (u32, Instant)>>,
}

impl AuthRateLimiter {
    fn is_blocked(&self, ip: IpAddr) -> bool {
        let Ok(mut map) = self.attempts.lock() else {
            return false;
        };
        let now = Instant::now();
        if let Some(&(count, first_at)) = map.get(&ip) {
            if now.saturating_duration_since(first_at) > AUTH_WINDOW {
                map.remove(&ip);
                return false;
            }
            return count >= MAX_AUTH_FAILURES;
        }
        false
    }

    fn record_failure(&self, ip: IpAddr) {
        let Ok(mut map) = self.attempts.lock() else {
            return;
        };
        let now = Instant::now();
        if map.len() > 256 {
            map.retain(|_, (_, ts)| now.saturating_duration_since(*ts) <= AUTH_WINDOW);
        }
        let entry = map.entry(ip).or_insert((0, now));
        if now.saturating_duration_since(entry.1) > AUTH_WINDOW {
            *entry = (1, now);
        } else {
            entry.0 = entry.0.saturating_add(1);
        }
    }

    fn record_success(&self, ip: IpAddr) {
        if let Ok(mut map) = self.attempts.lock() {
            map.remove(&ip);
        }
    }
}

fn constant_time_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    let max_len = ab.len().max(bb.len());
    let mut diff: u8 = if ab.len() == bb.len() { 0 } else { 1 };
    for i in 0..max_len {
        let x = ab.get(i).copied().unwrap_or(0);
        let y = bb.get(i).copied().unwrap_or(0);
        diff |= x ^ y;
    }
    diff == 0
}

fn is_authorized(state: &AppState, auth_header: Option<&str>) -> bool {
    match state.config.web_password.as_deref() {
        Some(expected) => auth_header
            .map(|got| constant_time_eq(got, expected))
            .unwrap_or(false),
        None => true,
    }
}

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
    let sem = Arc::new(Semaphore::new(MAX_CONCURRENT_CONNS));
    let auth_limiter = Arc::new(AuthRateLimiter::default());
    tokio::spawn(async move {
        let addr = format!("0.0.0.0:{port}");
        let listener = match TcpListener::bind(&addr).await {
            Ok(l) => {
                state.log(format!("[Web UI] Dashboard listening on http://{addr}"));
                if state.config.web_password.is_none() {
                    state.log_err("[Web UI] WARNING: WEB_PASSWORD is not set — Web Dashboard is open without authentication!");
                }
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
                    match accepted {
                        Ok((stream, peer_addr)) => {
                            let Ok(permit) = Arc::clone(&sem).try_acquire_owned() else {
                                drop(stream);
                                continue;
                            };
                            let st = Arc::clone(&state);
                            let http_c = http.clone();
                            let limiter = Arc::clone(&auth_limiter);
                            tokio::spawn(async move {
                                let _permit = permit;
                                let _ = handle_client(stream, peer_addr.ip(), st, http_c, limiter).await;
                            });
                        }
                        Err(err) => {
                            state.log_err(format!("[Web UI] Accept error: {err}"));
                            tokio::time::sleep(Duration::from_millis(80)).await;
                        }
                    }
                }
            }
        }
    });
}

async fn handle_client(
    mut stream: TcpStream,
    peer_ip: IpAddr,
    state: Arc<AppState>,
    http: HttpClient,
    auth_limiter: Arc<AuthRateLimiter>,
) -> Result<(), String> {
    let mut buf = Vec::with_capacity(2048);
    let mut tmp = [0u8; 1024];

    let header_end = loop {
        let n = timeout(IO_TIMEOUT, stream.read(&mut tmp))
            .await
            .map_err(|_| "header read timeout".to_string())?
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

    let mut content_length: Option<usize> = None;
    let mut auth_header: Option<String> = None;
    let mut content_type: Option<String> = None;
    let mut has_transfer_encoding = false;

    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            if key == "content-length" {
                let Ok(parsed) = val.parse::<usize>() else {
                    write_response(&mut stream, "400 Bad Request", "text/plain", b"Bad Content-Length").await;
                    return Ok(());
                };
                if content_length.is_some() {
                    write_response(&mut stream, "400 Bad Request", "text/plain", b"Duplicate Content-Length").await;
                    return Ok(());
                }
                content_length = Some(parsed);
            } else if key == "transfer-encoding" {
                has_transfer_encoding = true;
            } else if key == "content-type" {
                content_type = Some(val.to_ascii_lowercase());
            } else if key == "x-dashboard-password" {
                auth_header = Some(val.to_string());
            }
        }
    }

    if has_transfer_encoding {
        write_response(
            &mut stream,
            "411 Length Required",
            "application/json; charset=utf-8",
            b"{\"error\":\"Transfer-Encoding chunked tidak didukung; kirim Content-Length.\"}",
        )
        .await;
        return Ok(());
    }

    let content_length = content_length.unwrap_or(0);
    if content_length > MAX_REQUEST_BYTES {
        write_response(&mut stream, "413 Payload Too Large", "text/plain", b"Too large").await;
        return Ok(());
    }

    while buf.len() < header_end + content_length {
        let n = timeout(IO_TIMEOUT, stream.read(&mut tmp))
            .await
            .map_err(|_| "body read timeout".to_string())?
            .map_err(|e| format!("body read error: {e}"))?;
        if n == 0 {
            write_response(
                &mut stream,
                "400 Bad Request",
                "application/json; charset=utf-8",
                b"{\"error\":\"Request body terpotong.\"}",
            )
            .await;
            return Ok(());
        }
        buf.extend_from_slice(&tmp[..n]);
    }

    let body_slice = &buf[header_end..header_end + content_length];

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
        ("GET", "/assets/styles.css") => {
            write_response(
                &mut stream,
                "200 OK",
                "text/css; charset=utf-8",
                DASHBOARD_CSS.as_bytes(),
            )
            .await;
        }
        ("GET", "/assets/js/core.js") => {
            write_response(
                &mut stream,
                "200 OK",
                "application/javascript; charset=utf-8",
                JS_CORE.as_bytes(),
            )
            .await;
        }
        ("GET", "/assets/js/music.js") => {
            write_response(
                &mut stream,
                "200 OK",
                "application/javascript; charset=utf-8",
                JS_MUSIC.as_bytes(),
            )
            .await;
        }
        ("GET", "/assets/js/admin_ai.js") => {
            write_response(
                &mut stream,
                "200 OK",
                "application/javascript; charset=utf-8",
                JS_ADMIN_AI.as_bytes(),
            )
            .await;
        }
        ("GET", "/assets/js/status.js") => {
            write_response(
                &mut stream,
                "200 OK",
                "application/javascript; charset=utf-8",
                JS_STATUS.as_bytes(),
            )
            .await;
        }
        ("GET", "/health") => {
            write_response(&mut stream, "200 OK", "text/plain; charset=utf-8", b"ok").await;
        }
        ("HEAD", "/health") => {
            let header = "HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: 2\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n";
            let _ = timeout(IO_TIMEOUT, stream.write_all(header.as_bytes())).await;
            let _ = timeout(IO_TIMEOUT, stream.flush()).await;
        }
        ("GET", "/invite") => {
            if state.config.web_password.is_some() && auth_limiter.is_blocked(peer_ip) {
                write_response(
                    &mut stream,
                    "429 Too Many Requests",
                    "text/plain; charset=utf-8",
                    b"Too many failed auth attempts, retry in 1 minute.",
                )
                .await;
                return Ok(());
            }
            if !is_authorized(&state, auth_header.as_deref()) {
                if auth_header.is_some() {
                    auth_limiter.record_failure(peer_ip);
                }
                write_response(
                    &mut stream,
                    "401 Unauthorized",
                    "text/plain; charset=utf-8",
                    b"Unauthorized (WEB_PASSWORD required)",
                )
                .await;
                return Ok(());
            }
            auth_limiter.record_success(peer_ip);
            if let Some(url) = routes::build_invite_url(&state) {
                let header = format!(
                    "HTTP/1.1 302 Found\r\nLocation: {url}\r\nContent-Length: 0\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n"
                );
                let _ = timeout(IO_TIMEOUT, stream.write_all(header.as_bytes())).await;
                let _ = timeout(IO_TIMEOUT, stream.flush()).await;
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
            if state.config.web_password.is_some() && auth_limiter.is_blocked(peer_ip) {
                let err = json!({
                    "auth_required": true,
                    "authenticated": false,
                    "error": "Terlalu banyak percobaan password gagal, coba lagi 1 menit."
                });
                write_response(
                    &mut stream,
                    "429 Too Many Requests",
                    "application/json; charset=utf-8",
                    err.to_string().as_bytes(),
                )
                .await;
                return Ok(());
            }
            if !is_authorized(&state, auth_header.as_deref()) {
                if auth_header.is_some() {
                    auth_limiter.record_failure(peer_ip);
                }
                let payload = json!({
                    "auth_required": true,
                    "authenticated": false
                });
                write_response(
                    &mut stream,
                    "200 OK",
                    "application/json; charset=utf-8",
                    payload.to_string().as_bytes(),
                )
                .await;
                return Ok(());
            }
            auth_limiter.record_success(peer_ip);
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
            // Require application/json to block simple cross-origin CSRF POSTs
            if !content_type
                .as_deref()
                .map(|ct| ct.starts_with("application/json"))
                .unwrap_or(false)
            {
                let err = json!({ "error": "Content-Type harus application/json." });
                write_response(
                    &mut stream,
                    "415 Unsupported Media Type",
                    "application/json; charset=utf-8",
                    err.to_string().as_bytes(),
                )
                .await;
                return Ok(());
            }

            if state.config.web_password.is_some() && auth_limiter.is_blocked(peer_ip) {
                let err = json!({ "error": "Terlalu banyak percobaan password gagal. Tunggu 1 menit." });
                write_response(
                    &mut stream,
                    "429 Too Many Requests",
                    "application/json; charset=utf-8",
                    err.to_string().as_bytes(),
                )
                .await;
                return Ok(());
            }

            if !is_authorized(&state, auth_header.as_deref()) {
                auth_limiter.record_failure(peer_ip);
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
            auth_limiter.record_success(peer_ip);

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
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = timeout(IO_TIMEOUT, stream.write_all(header.as_bytes())).await;
    let _ = timeout(IO_TIMEOUT, stream.write_all(body)).await;
    let _ = timeout(IO_TIMEOUT, stream.flush()).await;
}
