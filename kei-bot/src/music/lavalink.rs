use std::{
    collections::HashSet,
    sync::{atomic::Ordering, Arc},
    time::Duration,
};

use futures_util::StreamExt;
use reqwest::Client;
use serde_json::{json, Value};
use tokio::{
    sync::{mpsc, watch},
    time::timeout,
};
use tokio_tungstenite::{
    connect_async_with_config,
    tungstenite::{
        client::IntoClientRequest,
        http::HeaderValue,
        protocol::WebSocketConfig,
        Message,
    },
};

use crate::{
    config::LavalinkNodeConfig,
    music::ResolvedInput,
    state::{AppState, BotCommand, LavalinkEvent, LavalinkSession, Track, VoiceStatus},
};

const PUBLIC_LAVALINK_LIST_URL: &str = "https://lavalink-list.ajieblogs.eu.org/All";

fn default_verified_nodes() -> Vec<LavalinkNodeConfig> {
    vec![
        LavalinkNodeConfig {
            name: "cratehost-ssl".to_string(),
            host: "lavalink-free.cratehost.in".to_string(),
            port: 443,
            password: "https://cratehost.in".to_string(),
            secure: true,
        },
        LavalinkNodeConfig {
            name: "trinium-2333".to_string(),
            host: "lavalink.triniumhost.com".to_string(),
            port: 2333,
            password: "kirito".to_string(),
            secure: false,
        },
        LavalinkNodeConfig {
            name: "naig-ssl".to_string(),
            host: "lavalink.naig.me".to_string(),
            port: 443,
            password: "naig1229".to_string(),
            secure: true,
        },
        LavalinkNodeConfig {
            name: "trinium-4333".to_string(),
            host: "lavalink.triniumhost.com".to_string(),
            port: 4333,
            password: "free".to_string(),
            secure: false,
        },
        LavalinkNodeConfig {
            name: "vinster-9018".to_string(),
            host: "freelavalinkvinster.in".to_string(),
            port: 9018,
            password: "youshallnotpass".to_string(),
            secure: false,
        },
        LavalinkNodeConfig {
            name: "millohost-id".to_string(),
            host: "lava-v4.millohost.my.id".to_string(),
            port: 443,
            password: "https://discord.gg/mjS5J2K3ep".to_string(),
            secure: true,
        },
        LavalinkNodeConfig {
            name: "trinium-ssl".to_string(),
            host: "lavalink-v4.triniumhost.com".to_string(),
            port: 443,
            password: "free".to_string(),
            secure: true,
        },
        LavalinkNodeConfig {
            name: "nodelink-2".to_string(),
            host: "nodelink-02.triniumhost.com".to_string(),
            port: 443,
            password: "trinium".to_string(),
            secure: true,
        },
        LavalinkNodeConfig {
            name: "nodelink-1".to_string(),
            host: "nodelink.triniumhost.com".to_string(),
            port: 443,
            password: "free".to_string(),
            secure: true,
        },
    ]
}

pub fn available_nodes(state: &AppState) -> Vec<LavalinkNodeConfig> {
    let mut list = Vec::new();
    let mut seen = HashSet::new();
    for node in state
        .custom_lavalink_nodes()
        .into_iter()
        .chain(state.config.lavalink_nodes.iter().cloned())
        .chain(default_verified_nodes())
    {
        let key = format!("{}:{}", node.host.to_ascii_lowercase(), node.port);
        if seen.insert(key) {
            list.push(node);
        }
    }
    list
}

async fn build_node_pool(http: &Client, state: &AppState) -> Vec<LavalinkNodeConfig> {
    let mut pool = Vec::new();
    let mut seen = HashSet::new();

    let mut push_unique = |node: LavalinkNodeConfig| {
        let key = format!("{}:{}", node.host.to_ascii_lowercase(), node.port);
        if seen.insert(key) {
            pool.push(node);
        }
    };

    // 1. Custom nodes added via /node have highest priority
    for node in state.custom_lavalink_nodes() {
        push_unique(node);
    }

    // 2. Custom nodes from .env
    for node in &state.config.lavalink_nodes {
        push_unique(node.clone());
    }

    // 2. Curated verified v4 nodes (with YouTube/Spotify/SoundCloud + DAVE)
    for node in default_verified_nodes() {
        push_unique(node);
    }

    // 3. Dynamically append any fresh public v4 nodes from lavalink-list
    if let Ok(Ok(resp)) = timeout(
        Duration::from_secs(8),
        http.get(PUBLIC_LAVALINK_LIST_URL).send(),
    )
    .await
    {
        if resp.status().is_success() {
            if let Ok(Ok(Value::Array(items))) =
                timeout(Duration::from_secs(8), resp.json::<Value>()).await
            {
                for item in items {
                    if item.get("version").and_then(Value::as_str) != Some("v4") {
                        continue;
                    }
                    let Some(host) = item.get("host").and_then(Value::as_str) else {
                        continue;
                    };
                    if host.eq_ignore_ascii_case("freelavalinkvinster.in") {
                        continue;
                    }
                    let Some(port) = item
                        .get("port")
                        .and_then(Value::as_u64)
                        .and_then(|p| u16::try_from(p).ok())
                        .filter(|&p| p > 0)
                    else {
                        continue;
                    };
                    let Some(password) = item.get("password").and_then(Value::as_str) else {
                        continue;
                    };
                    let secure = item.get("secure").and_then(Value::as_bool).unwrap_or(false);
                    let name = item
                        .get("identifier")
                        .and_then(Value::as_str)
                        .unwrap_or(host)
                        .to_string();
                    push_unique(LavalinkNodeConfig {
                        name,
                        host: host.to_string(),
                        port,
                        password: password.to_string(),
                        secure,
                    });
                }
            }
        }
    }

    pool
}

pub async fn probe_node(http: &Client, node: &LavalinkNodeConfig, skip_overloaded: bool) -> bool {
    let info_url = format!("{}/v4/info", node.http_base());
    let Ok(Ok(resp)) = timeout(
        Duration::from_secs(4),
        http.get(&info_url)
            .header("Authorization", &node.password)
            .send(),
    )
    .await
    else {
        return false;
    };
    if !resp.status().is_success() {
        return false;
    }
    if timeout(Duration::from_secs(4), resp.json::<Value>())
        .await
        .ok()
        .and_then(Result::ok)
        .is_none()
    {
        return false;
    }

    if skip_overloaded {
        let stats_url = format!("{}/v4/stats", node.http_base());
        if let Ok(Ok(sresp)) = timeout(
            Duration::from_secs(3),
            http.get(&stats_url)
                .header("Authorization", &node.password)
                .send(),
        )
        .await
        {
            if sresp.status().is_success() {
                if let Ok(Ok(st)) = timeout(Duration::from_secs(3), sresp.json::<Value>()).await {
                    let sys_load = st
                        .pointer("/cpu/systemLoad")
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0);
                    let lava_load = st
                        .pointer("/cpu/lavalinkLoad")
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0);
                    if sys_load > 0.90 || lava_load > 0.80 {
                        return false;
                    }
                }
            }
        }
    }

    true
}

pub fn spawn_lavalink_manager(
    state: Arc<AppState>,
    http: Client,
    event_tx: mpsc::UnboundedSender<LavalinkEvent>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    tokio::spawn(async move {
        // Wait until Discord READY provides bot_id
        let bot_id = loop {
            if *shutdown_rx.borrow() {
                return;
            }
            if let Some(id) = state.bot_id.read().ok().and_then(|g| *g) {
                break id;
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(500)) => {}
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        return;
                    }
                }
            }
        };

        let mut node_idx: usize = 0;

        loop {
            if *shutdown_rx.borrow() {
                break;
            }

            let pool = build_node_pool(&http, &state).await;
            if pool.is_empty() {
                state.log_err("[Lavalink] No Lavalink nodes configured or discovered.");
                tokio::time::sleep(Duration::from_secs(15)).await;
                continue;
            }

            state.lavalink_force_switch.store(false, Ordering::Relaxed);
            let mut preferred_idx: Option<usize> = None;
            if let Some(preferred) = state.take_preferred_lavalink_node() {
                if let Some(pos) = pool.iter().position(|n| n.name == preferred) {
                    node_idx = pos;
                    preferred_idx = Some(pos);
                }
            }

            let mut connected_any = false;
            'passes: for skip_overloaded in [true, false] {
                let mut probe_futs = Vec::with_capacity(pool.len());
                for offset in 0..pool.len() {
                    let idx = (node_idx + offset) % pool.len();
                    let node = &pool[idx];
                    let check_load = skip_overloaded && preferred_idx != Some(idx);
                    let http_c = http.clone();
                    probe_futs.push(async move { (idx, probe_node(&http_c, node, check_load).await) });
                }
                let probe_results = futures_util::future::join_all(probe_futs).await;

                for (idx, healthy) in probe_results {
                    if *shutdown_rx.borrow() {
                        break 'passes;
                    }
                    if !healthy {
                        continue;
                    }
                    let node = &pool[idx];

                    state.log(format!(
                        "[Lavalink] Connecting to {} ({}:{})...",
                        node.name, node.host, node.port
                    ));

                    match run_node_session(
                        node,
                        bot_id,
                        Arc::clone(&state),
                        event_tx.clone(),
                        shutdown_rx.clone(),
                    )
                    .await
                    {
                        Ok(()) => {
                            connected_any = true;
                            break 'passes;
                        }
                        Err(err) => {
                            state.set_lavalink(None);
                            let _ = event_tx.send(LavalinkEvent::NodeDisconnected);
                            state.log_err(format!(
                                "[Lavalink] Node {} disconnected: {err}",
                                node.name
                            ));
                            node_idx = (idx + 1) % pool.len();
                            connected_any = true;
                            break 'passes;
                        }
                    }
                }
            }

            if *shutdown_rx.borrow() {
                break;
            }

            let wait_secs = if connected_any { 3 } else { 10 };
            if !connected_any {
                state.log_err(
                    "[Lavalink] All public nodes temporarily unreachable; retrying in 10s...",
                );
            }

            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(wait_secs)) => {}
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
            }
        }

        state.set_lavalink(None);
    });
}

async fn run_node_session(
    node: &LavalinkNodeConfig,
    bot_id: u64,
    state: Arc<AppState>,
    event_tx: mpsc::UnboundedSender<LavalinkEvent>,
    mut shutdown_rx: watch::Receiver<bool>,
) -> Result<(), String> {
    let mut req = node
        .ws_url()
        .into_client_request()
        .map_err(|e| format!("Invalid WS URL: {e}"))?;

    let headers = req.headers_mut();
    headers.insert(
        "Authorization",
        HeaderValue::from_str(&node.password).map_err(|e| format!("Invalid password header: {e}"))?,
    );
    headers.insert(
        "User-Id",
        HeaderValue::from_str(&bot_id.to_string()).map_err(|e| format!("Invalid User-Id: {e}"))?,
    );
    headers.insert("Client-Name", HeaderValue::from_static("Lavalink-Client/4.0.0"));
    headers.insert("User-Agent", HeaderValue::from_static("Lavalink-Client/4.0.0"));

    let mut ws_cfg = WebSocketConfig::default();
    ws_cfg.max_message_size = Some(4 * 1024 * 1024);
    ws_cfg.max_frame_size = Some(2 * 1024 * 1024);

    let (mut ws, _) = timeout(
        Duration::from_secs(12),
        connect_async_with_config(req, Some(ws_cfg), false),
    )
    .await
    .map_err(|_| "WebSocket connect timeout".to_string())?
    .map_err(|e| format!("WebSocket connect error: {e}"))?;

    let mut last_activity = std::time::Instant::now();
    let mut last_voice_recover: Option<std::time::Instant> = None;
    let mut switch_check = tokio::time::interval(Duration::from_millis(500));

    loop {
        tokio::select! {
            _ = switch_check.tick() => {
                if state.lavalink_force_switch.swap(false, Ordering::Relaxed) {
                    let _ = ws.close(None).await;
                    return Err("Switching Lavalink node as requested / after error...".to_string());
                }
                if last_activity.elapsed() > Duration::from_secs(120) {
                    let _ = ws.close(None).await;
                    return Err("Lavalink WebSocket inactivity timeout (>120s)".to_string());
                }
            }
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    let _ = ws.close(None).await;
                    return Ok(());
                }
            }
            msg = ws.next() => {
                last_activity = std::time::Instant::now();
                match msg {
                    Some(Ok(Message::Text(txt))) => {
                        let Ok(val) = serde_json::from_str::<Value>(&txt) else {
                            continue;
                        };
                        match val.get("op").and_then(Value::as_str) {
                            Some("ready") => {
                                if let Some(sid) = val.get("sessionId").and_then(Value::as_str) {
                                    state.set_lavalink(Some(LavalinkSession {
                                        name: node.name.clone(),
                                        base_url: node.http_base(),
                                        password: node.password.clone(),
                                        session_id: sid.to_string(),
                                    }));
                                    state.log(format!(
                                        "[Lavalink] Ready on {} (session {}).",
                                        node.name, sid
                                    ));
                                    state.send_cmd(BotCommand::LavalinkReady);
                                }
                            }
                            Some("playerUpdate") => {
                                let gid = val
                                    .get("guildId")
                                    .and_then(Value::as_str)
                                    .and_then(|s| s.parse::<u64>().ok());
                                if gid == state.guild_id() && !state.is_paused() {
                                    let connected = val
                                        .pointer("/state/connected")
                                        .and_then(Value::as_bool)
                                        .unwrap_or(false);
                                    let ping = val
                                        .pointer("/state/ping")
                                        .and_then(Value::as_i64)
                                        .unwrap_or(-1);
                                    if ping > 0 {
                                        state.set_lavalink_ping(ping as u64);
                                    }
                                    if let Some(pos_ms) =
                                        val.pointer("/state/position").and_then(Value::as_u64)
                                    {
                                        if state.current_track().is_some() {
                                            state.set_track_position(pos_ms);
                                        }
                                    }
                                    let was_connected = state.is_lavalink_voice_connected();
                                    state.set_lavalink_voice_connected(connected);
                                    if connected {
                                        if !was_connected {
                                            state.log(format!(
                                                "[Lavalink] Voice connected on {} (ping={}ms).",
                                                node.name, ping
                                            ));
                                        }
                                        state.set_status(VoiceStatus::Connected {
                                            endpoint: format!("Lavalink: {}", node.name),
                                            dave_version: 1,
                                        });
                                    }
                                }
                            }
                            Some("event") => {
                                let ev_gid = val
                                    .get("guildId")
                                    .and_then(Value::as_str)
                                    .and_then(|s| s.parse::<u64>().ok());
                                if ev_gid.is_some() && ev_gid != state.guild_id() {
                                    continue;
                                }
                                let ev_type = val.get("type").and_then(Value::as_str).unwrap_or("");
                                match ev_type {
                                    "TrackStartEvent" => {
                                        let title = val
                                            .pointer("/track/info/title")
                                            .and_then(Value::as_str)
                                            .unwrap_or("unknown");
                                        let encoded = val
                                            .pointer("/track/encoded")
                                            .and_then(Value::as_str)
                                            .map(String::from);
                                        state.log(format!("[Lavalink] Track started: {title}"));
                                        let _ = event_tx.send(LavalinkEvent::TrackStart { encoded });
                                    }
                                    "TrackEndEvent" => {
                                        let reason = val
                                            .get("reason")
                                            .and_then(Value::as_str)
                                            .unwrap_or("finished")
                                            .to_string();
                                        let encoded = val
                                            .pointer("/track/encoded")
                                            .and_then(Value::as_str)
                                            .map(String::from);
                                        state.log(format!("[Lavalink] Track ended (reason={reason})."));
                                        let _ = event_tx.send(LavalinkEvent::TrackEnd { reason, encoded });
                                    }
                                    "TrackExceptionEvent" => {
                                        let raw_msg = val
                                            .pointer("/exception/message")
                                            .and_then(Value::as_str)
                                            .unwrap_or("Track playback failed");
                                        let short_msg = raw_msg
                                            .lines()
                                            .take(2)
                                            .collect::<Vec<_>>()
                                            .join(" | ");
                                        state.log_err(format!("[Lavalink] Track exception: {short_msg}"));
                                        let _ = event_tx.send(LavalinkEvent::TrackException {
                                            message: short_msg,
                                        });
                                    }
                                    "TrackStuckEvent" => {
                                        let thresh = val
                                            .get("thresholdMs")
                                            .and_then(Value::as_u64)
                                            .unwrap_or(0);
                                        state.log_err(format!(
                                            "[Lavalink] Track stuck (threshold={thresh}ms), skipping/recovering..."
                                        ));
                                        let _ = event_tx.send(LavalinkEvent::TrackStuck);
                                    }
                                    "WebSocketClosedEvent" => {
                                        let code = val.get("code").and_then(Value::as_u64).unwrap_or(0);
                                        let reason = val
                                            .get("reason")
                                            .and_then(Value::as_str)
                                            .unwrap_or("");
                                        let by_remote = val
                                            .get("byRemote")
                                            .and_then(Value::as_bool)
                                            .unwrap_or(false);
                                        state.set_lavalink_voice_connected(false);
                                        state.log_err(format!(
                                            "[Lavalink] Discord voice socket closed (code {code}, remote={by_remote}): {reason}"
                                        ));
                                        if code == 4017
                                            || code >= 5000
                                            || reason.contains("worker_failed")
                                        {
                                            return Err(format!(
                                                "Node voice worker error (code {code}: {reason}), switching to next node..."
                                            ));
                                        }
                                        if code != 4014
                                            && !state.is_paused()
                                            && state.target().is_some()
                                            && last_voice_recover
                                                .map(|t| t.elapsed() >= Duration::from_secs(4))
                                                .unwrap_or(true)
                                        {
                                            last_voice_recover = Some(std::time::Instant::now());
                                            state.log(format!(
                                                "[Lavalink] Memulihkan koneksi voice setelah socket closed ({code})..."
                                            ));
                                            state.send_cmd(BotCommand::JoinOrReconnect);
                                            let _ = event_tx.send(LavalinkEvent::VoiceLost);
                                        }
                                    }
                                    _ => {}
                                }
                            }
                            _ => {}
                        }
                    }
                    Some(Ok(Message::Ping(_))) | Some(Ok(Message::Pong(_))) | Some(Ok(Message::Binary(_))) => {}
                    Some(Ok(Message::Close(frame))) => {
                        return Err(format!("Closed: {frame:?}"));
                    }
                    Some(Err(e)) => {
                        return Err(format!("Read error: {e}"));
                    }
                    None => {
                        return Err("Stream ended".to_string());
                    }
                    _ => {}
                }
            }
        }
    }
}

pub fn url_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 3);
    for b in input.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => {
                out.push_str(&format!("%{b:02X}"));
            }
        }
    }
    out
}

fn parse_lavalink_track(
    item: &Value,
    requested_by: String,
    requested_by_id: Option<u64>,
) -> Option<Track> {
    let encoded = item.get("encoded").and_then(Value::as_str)?.to_string();
    let info = item.get("info")?;
    let title = info
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("Unknown Title")
        .to_string();
    let author = info
        .get("author")
        .and_then(Value::as_str)
        .unwrap_or("Unknown Artist")
        .to_string();
    let uri = info
        .get("uri")
        .and_then(Value::as_str)
        .filter(|u| u.starts_with("http://") || u.starts_with("https://"))
        .unwrap_or("")
        .to_string();
    let thumbnail = info
        .get("artworkUrl")
        .and_then(Value::as_str)
        .filter(|u| u.starts_with("http://") || u.starts_with("https://"))
        .map(String::from);
    let is_stream = info
        .get("isStream")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let length_ms = info.get("length").and_then(Value::as_u64).unwrap_or(0);
    let duration_secs = if is_stream || length_ms == 0 {
        None
    } else {
        Some((length_ms / 1000).max(1))
    };

    Some(Track {
        title,
        author,
        thumbnail,
        webpage_url: uri,
        encoded: Some(encoded),
        lazy_query: None,
        duration_secs,
        requested_by,
        requested_by_id,
    })
}

async fn load_tracks_raw(
    http: &Client,
    session: &LavalinkSession,
    identifier: &str,
) -> Result<Value, String> {
    let url = format!(
        "{}/v4/loadtracks?identifier={}",
        session.base_url,
        url_encode(identifier)
    );
    let resp = timeout(
        Duration::from_secs(15),
        http.get(&url)
            .header("Authorization", &session.password)
            .send(),
    )
    .await
    .map_err(|_| "Lavalink loadtracks timeout".to_string())?
    .map_err(|e| format!("Lavalink request error: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("Lavalink HTTP {}", resp.status()));
    }

    timeout(Duration::from_secs(12), resp.json::<Value>())
        .await
        .map_err(|_| "Lavalink JSON timeout".to_string())?
        .map_err(|e| format!("Lavalink JSON parse error: {e}"))
}

fn parse_load_result(
    val: &Value,
    requested_by: String,
    requested_by_id: Option<u64>,
) -> Result<ResolvedInput, String> {
    let load_type = val.get("loadType").and_then(Value::as_str).unwrap_or("empty");
    match load_type {
        "track" => {
            let data = val
                .get("data")
                .ok_or_else(|| "Data lagu tidak ditemukan.".to_string())?;
            let track = parse_lavalink_track(data, requested_by, requested_by_id)
                .ok_or_else(|| "Gagal membaca metadata lagu dari Lavalink.".to_string())?;
            Ok(ResolvedInput::Single(track))
        }
        "search" => {
            let first = val
                .pointer("/data/0")
                .ok_or_else(|| "Lagu tidak ditemukan.".to_string())?;
            let track = parse_lavalink_track(first, requested_by, requested_by_id)
                .ok_or_else(|| "Gagal membaca hasil pencarian Lavalink.".to_string())?;
            Ok(ResolvedInput::Single(track))
        }
        "playlist" => {
            let name = val
                .pointer("/data/info/name")
                .and_then(Value::as_str)
                .unwrap_or("Playlist")
                .to_string();
            let raw_tracks = val
                .pointer("/data/tracks")
                .and_then(Value::as_array)
                .ok_or_else(|| "Playlist kosong.".to_string())?;

            let mut tracks = Vec::new();
            for item in raw_tracks.iter().take(50) {
                if let Some(t) =
                    parse_lavalink_track(item, requested_by.clone(), requested_by_id)
                {
                    tracks.push(t);
                }
            }
            if tracks.is_empty() {
                return Err("Playlist tidak berisi lagu yang bisa diputar.".to_string());
            }
            if tracks.len() == 1 {
                Ok(ResolvedInput::Single(tracks.remove(0)))
            } else {
                Ok(ResolvedInput::Playlist { name, tracks })
            }
        }
        "empty" => Err("Lagu tidak ditemukan.".to_string()),
        "error" => {
            let msg = val
                .pointer("/data/message")
                .and_then(Value::as_str)
                .unwrap_or("Lavalink gagal memuat lagu");
            Err(msg.to_string())
        }
        other => Err(format!("Respons Lavalink tidak dikenali: {other}")),
    }
}

pub async fn search_alternative_source(
    http: &Client,
    state: &AppState,
    title: &str,
    requested_by: String,
    requested_by_id: Option<u64>,
) -> Option<Track> {
    let session = state.active_lavalink()?;
    // Strip bracketed tags like (Official Video), [Lyrics], | Subtitles
    let clean = title
        .split('|')
        .next()
        .unwrap_or(title)
        .replace("Nightcore - ", "")
        .trim()
        .to_string();
    let q = if clean.len() >= 3 { clean } else { title.trim().to_string() };

    for prefix in ["scsearch:", "dzsearch:"] {
        let id = format!("{prefix}{q}");
        if let Ok(val) = load_tracks_raw(http, &session, &id).await {
            if let Ok(res) = parse_load_result(&val, requested_by.clone(), requested_by_id) {
                let candidate = match res {
                    ResolvedInput::Single(t) => Some(t),
                    ResolvedInput::Playlist { mut tracks, .. } => tracks.drain(..).next(),
                };
                if let Some(t) = candidate {
                    return Some(t);
                }
            }
        }
    }
    None
}

pub async fn search_tracks(
    http: &Client,
    state: &AppState,
    raw_query: &str,
    requested_by: String,
    requested_by_id: Option<u64>,
    limit: usize,
) -> Result<Vec<Track>, String> {
    let session = state.active_lavalink().ok_or_else(|| {
        "Lavalink sedang menghubungkan ke node... coba lagi sebentar.".to_string()
    })?;
    let query = raw_query.trim();
    if query.is_empty() {
        return Err("Masukkan kata kunci pencarian lagu.".to_string());
    }

    let prefixes: Vec<String> = if query.starts_with("http://") || query.starts_with("https://") {
        vec![query.to_string()]
    } else {
        vec![format!("ytsearch:{query}"), format!("scsearch:{query}")]
    };

    for identifier in prefixes {
        let Ok(val) = load_tracks_raw(http, &session, &identifier).await else {
            continue;
        };
        let load_type = val.get("loadType").and_then(Value::as_str).unwrap_or("empty");
        let mut tracks = Vec::new();
        match load_type {
            "search" => {
                if let Some(arr) = val.get("data").and_then(Value::as_array) {
                    for item in arr.iter().take(limit) {
                        if let Some(t) =
                            parse_lavalink_track(item, requested_by.clone(), requested_by_id)
                        {
                            tracks.push(t);
                        }
                    }
                }
            }
            "track" => {
                if let Some(item) = val.get("data") {
                    if let Some(t) =
                        parse_lavalink_track(item, requested_by.clone(), requested_by_id)
                    {
                        tracks.push(t);
                    }
                }
            }
            "playlist" => {
                if let Some(arr) = val.pointer("/data/tracks").and_then(Value::as_array) {
                    for item in arr.iter().take(limit) {
                        if let Some(t) =
                            parse_lavalink_track(item, requested_by.clone(), requested_by_id)
                        {
                            tracks.push(t);
                        }
                    }
                }
            }
            _ => {}
        }
        if !tracks.is_empty() {
            return Ok(tracks);
        }
    }

    Err(format!("Tidak ada hasil pencarian untuk `{query}`."))
}

pub async fn load_tracks(
    http: &Client,
    state: &AppState,
    raw_query: &str,
    requested_by: String,
    requested_by_id: Option<u64>,
) -> Result<ResolvedInput, String> {
    let session = state.active_lavalink().ok_or_else(|| {
        "Lavalink sedang menghubungkan ke node... coba lagi dalam beberapa detik.".to_string()
    })?;

    let query = raw_query.trim();
    let is_url = query.starts_with("http://") || query.starts_with("https://");

    if is_url {
        let val = load_tracks_raw(http, &session, query).await?;
        return parse_load_result(&val, requested_by, requested_by_id);
    }

    // For text search: try ytsearch first, then scsearch fallback
    let yt_id = format!("ytsearch:{query}");
    match load_tracks_raw(http, &session, &yt_id)
        .await
        .and_then(|v| parse_load_result(&v, requested_by.clone(), requested_by_id))
    {
        Ok(res) => Ok(res),
        Err(yt_err) => {
            state.log_err(format!(
                "[Lavalink] ytsearch failed ({yt_err}), trying scsearch..."
            ));
            let sc_id = format!("scsearch:{query}");
            let val = load_tracks_raw(http, &session, &sc_id).await?;
            parse_load_result(&val, requested_by, requested_by_id)
        }
    }
}

async fn patch_player(
    http: &Client,
    state: &AppState,
    session: &LavalinkSession,
    guild_id: u64,
    body: Value,
) -> Result<(), String> {
    let url = format!(
        "{}/v4/sessions/{}/players/{guild_id}?noReplace=false",
        session.base_url, session.session_id
    );
    let resp = timeout(
        Duration::from_secs(10),
        http.patch(&url)
            .header("Authorization", &session.password)
            .json(&body)
            .send(),
    )
    .await
    .map_err(|_| "Lavalink PATCH player timeout".to_string())?
    .map_err(|e| format!("Lavalink PATCH player error: {e}"))?;

    if !resp.status().is_success() {
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if matches!(status.as_u16(), 404 | 502 | 503 | 504) {
            state.lavalink_force_switch.store(true, Ordering::Relaxed);
        }
        return Err(format!("Lavalink PATCH HTTP {status}: {text}"));
    }
    Ok(())
}

pub async fn update_player_voice(
    http: &Client,
    state: &AppState,
    guild_id: u64,
    channel_id: u64,
    session_id: &str,
    token: &str,
    endpoint: &str,
) -> Result<(), String> {
    let Some(session) = state.active_lavalink() else {
        return Err("Lavalink belum terhubung".to_string());
    };
    // Pass Discord's VOICE_SERVER_UPDATE endpoint verbatim (MUST preserve path like `eeu.discord.media:443/1489805426760614102`!)
    let exact_ep = endpoint
        .trim()
        .trim_start_matches("wss://")
        .trim_start_matches("https://");

    if let Err(err) = patch_player(
        http,
        state,
        &session,
        guild_id,
        json!({
            "voice": {
                "token": token,
                "endpoint": exact_ep,
                "sessionId": session_id,
                "channelId": channel_id.to_string()
            }
        }),
    )
    .await
    {
        if err.contains("500") || err.contains("Failed to connect to voice") {
            state.lavalink_force_switch.store(true, Ordering::Relaxed);
        }
        return Err(err);
    }

    state.set_lavalink_voice_connected(true);
    state.set_status(VoiceStatus::Connected {
        endpoint: format!("Lavalink: {}", session.name),
        dave_version: 1,
    });
    state.log(format!(
        "[Lavalink] Sent voice credentials to {} (guild={}, ch={}, ep={}).",
        session.name, guild_id, channel_id, exact_ep
    ));
    Ok(())
}

pub fn filter_payload(preset: &str) -> Value {
    match preset.trim().to_ascii_lowercase().as_str() {
        "bassboost" | "bass" => json!({
            "equalizer": [
                { "band": 0, "gain": 0.25 },
                { "band": 1, "gain": 0.20 },
                { "band": 2, "gain": 0.15 },
                { "band": 3, "gain": 0.08 }
            ]
        }),
        "nightcore" | "nc" => json!({
            "timescale": { "speed": 1.25, "pitch": 1.25, "rate": 1.0 }
        }),
        "slowed" | "slow" => json!({
            "timescale": { "speed": 0.85, "pitch": 0.85, "rate": 1.0 }
        }),
        "vaporwave" | "vw" => json!({
            "timescale": { "speed": 0.80, "pitch": 0.80, "rate": 1.0 },
            "tremolo": { "frequency": 2.0, "depth": 0.25 }
        }),
        "8d" | "rotation" => json!({
            "rotation": { "rotationHz": 0.2 }
        }),
        "karaoke" => json!({
            "karaoke": {
                "level": 1.0,
                "monoLevel": 1.0,
                "filterBand": 220.0,
                "filterWidth": 100.0
            }
        }),
        "tremolo" => json!({
            "tremolo": { "frequency": 4.0, "depth": 0.5 }
        }),
        _ => json!({}),
    }
}

pub async fn set_filters(
    http: &Client,
    state: &AppState,
    guild_id: u64,
    preset: &str,
) -> Result<(), String> {
    let Some(session) = state.active_lavalink() else {
        return Ok(());
    };
    patch_player(
        http,
        state,
        &session,
        guild_id,
        json!({ "filters": filter_payload(preset) }),
    )
    .await
}

pub async fn play_track(
    http: &Client,
    state: &AppState,
    guild_id: u64,
    encoded: &str,
    volume: u16,
) -> Result<(), String> {
    let Some(session) = state.active_lavalink() else {
        return Err("Lavalink belum terhubung".to_string());
    };
    let active_filter = state.audio_filter();
    let mut body = json!({
        "track": { "encoded": encoded },
        "paused": false,
        "volume": volume
    });
    if active_filter != "off" {
        body["filters"] = filter_payload(&active_filter);
    }
    patch_player(http, state, &session, guild_id, body).await
}

pub async fn stop_player(http: &Client, state: &AppState, guild_id: u64) -> Result<(), String> {
    let Some(session) = state.active_lavalink() else {
        return Ok(());
    };
    patch_player(
        http,
        state,
        &session,
        guild_id,
        json!({
            "track": { "encoded": Value::Null },
            "paused": false
        }),
    )
    .await
}

pub async fn set_paused(
    http: &Client,
    state: &AppState,
    guild_id: u64,
    paused: bool,
) -> Result<(), String> {
    let Some(session) = state.active_lavalink() else {
        return Ok(());
    };
    patch_player(http, state, &session, guild_id, json!({ "paused": paused })).await
}

pub async fn set_volume(
    http: &Client,
    state: &AppState,
    guild_id: u64,
    volume: u16,
) -> Result<(), String> {
    let Some(session) = state.active_lavalink() else {
        return Ok(());
    };
    patch_player(http, state, &session, guild_id, json!({ "volume": volume })).await
}

pub async fn seek_player(
    http: &Client,
    state: &AppState,
    guild_id: u64,
    position_ms: u64,
) -> Result<(), String> {
    let Some(session) = state.active_lavalink() else {
        return Err("Lavalink belum terhubung.".to_string());
    };
    patch_player(http, state, &session, guild_id, json!({ "position": position_ms })).await
}

pub async fn destroy_player(http: &Client, state: &AppState, guild_id: u64) {
    let Some(session) = state.active_lavalink() else {
        return;
    };
    let url = format!(
        "{}/v4/sessions/{}/players/{guild_id}",
        session.base_url, session.session_id
    );
    let _ = timeout(
        Duration::from_secs(6),
        http.delete(&url)
            .header("Authorization", &session.password)
            .send(),
    )
    .await;
}
