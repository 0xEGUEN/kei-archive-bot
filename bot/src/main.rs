mod voice;

use std::{env, process, time::Duration};

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::{
    net::TcpStream,
    sync::{mpsc, watch},
    task::JoinHandle,
    time::{sleep_until, timeout, Instant},
};
use tokio_tungstenite::{
    tungstenite::{protocol::WebSocketConfig, Message},
    MaybeTlsStream, WebSocketStream,
};

use voice::{run_voice_session, VoiceConnectionInfo};

const DISCORD_GATEWAY_URL: &str = "wss://gateway.discord.gg/?v=10&encoding=json";
// GUILDS (1 << 0) | GUILD_VOICE_STATES (1 << 7)
const GATEWAY_INTENTS: u64 = (1 << 0) | (1 << 7);

type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

#[derive(Clone)]
struct Config {
    token: String,
    guild_id: u64,
    voice_channel_id: u64,
    self_mute: bool,
    self_deaf: bool,
}

fn parse_bool_env(name: &str, default: bool) -> bool {
    match env::var(name) {
        Ok(val) => match val.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" | "y" => true,
            "false" | "0" | "no" | "n" => false,
            _ => default,
        },
        Err(_) => default,
    }
}

fn load_config() -> Result<Config, String> {
    let token = env::var("DISCORD_TOKEN")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "DISCORD_TOKEN is missing".to_string())?;

    let guild_raw = env::var("GUILD_ID")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "GUILD_ID is missing".to_string())?;
    let guild_id: u64 = guild_raw
        .parse()
        .map_err(|_| format!("GUILD_ID '{guild_raw}' must be a valid integer ID"))?;

    let channel_raw = env::var("VOICE_CHANNEL_ID")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "VOICE_CHANNEL_ID is missing".to_string())?;
    let voice_channel_id: u64 = channel_raw
        .parse()
        .map_err(|_| format!("VOICE_CHANNEL_ID '{channel_raw}' must be a valid integer ID"))?;

    Ok(Config {
        token,
        guild_id,
        voice_channel_id,
        self_mute: parse_bool_env("SELF_MUTE", true),
        self_deaf: parse_bool_env("SELF_DEAF", true),
    })
}

async fn send_payload(ws: &mut WsStream, value: &Value) -> Result<(), String> {
    ws.send(Message::text(value.to_string()))
        .await
        .map_err(|e| format!("Gateway send error: {e}"))
}

async fn send_voice_state(
    ws: &mut WsStream,
    guild_id: u64,
    channel_id: Option<u64>,
    self_mute: bool,
    self_deaf: bool,
) -> Result<(), String> {
    let channel_val = match channel_id {
        Some(id) => Value::String(id.to_string()),
        None => Value::Null,
    };

    let payload = json!({
        "op": 4,
        "d": {
            "guild_id": guild_id.to_string(),
            "channel_id": channel_val,
            "self_mute": self_mute,
            "self_deaf": self_deaf
        }
    });

    send_payload(ws, &payload).await
}

struct ActiveVoiceTask {
    task_id: u64,
    cancel_tx: watch::Sender<bool>,
    handle: JoinHandle<()>,
}

impl ActiveVoiceTask {
    async fn stop(self) {
        let _ = self.cancel_tx.send(true);
        let _ = self.handle.await;
    }
}

struct PendingVoice {
    user_id: Option<u64>,
    session_id: Option<String>,
    token: Option<String>,
    endpoint: Option<String>,
}

impl PendingVoice {
    fn new() -> Self {
        Self {
            user_id: None,
            session_id: None,
            token: None,
            endpoint: None,
        }
    }

    fn build_info(&self, guild_id: u64, channel_id: u64) -> Option<VoiceConnectionInfo> {
        Some(VoiceConnectionInfo {
            guild_id,
            channel_id,
            user_id: self.user_id?,
            session_id: self.session_id.clone()?,
            token: self.token.clone()?,
            endpoint: self.endpoint.clone()?,
        })
    }
}

fn spawn_voice_task(
    task_id: u64,
    info: VoiceConnectionInfo,
    ended_tx: mpsc::UnboundedSender<(u64, Result<(), String>)>,
) -> ActiveVoiceTask {
    let (cancel_tx, cancel_rx) = watch::channel(false);
    let handle = tokio::spawn(async move {
        let res = run_voice_session(info, cancel_rx).await;
        let _ = ended_tx.send((task_id, res));
    });
    ActiveVoiceTask {
        task_id,
        cancel_tx,
        handle,
    }
}

async fn run_gateway_session(
    config: &Config,
    mut shutdown_rx: watch::Receiver<bool>,
) -> Result<(), String> {
    let ws_config = WebSocketConfig::default()
        .max_message_size(None)
        .max_frame_size(None);

    let (mut ws, _) = timeout(
        Duration::from_secs(15),
        tokio_tungstenite::connect_async_with_config(DISCORD_GATEWAY_URL, Some(ws_config), true),
    )
    .await
    .map_err(|_| "Gateway WebSocket connect timed out".to_string())?
    .map_err(|e| format!("Gateway WebSocket connect error: {e}"))?;

    // Wait for OP 10 Hello
    let hello_interval_ms = loop {
        let frame = timeout(Duration::from_secs(15), ws.next())
            .await
            .map_err(|_| "Timed out waiting for Gateway Hello".to_string())?;
        match frame {
            Some(Ok(Message::Text(text))) => {
                let val: Value = serde_json::from_str(&text)
                    .map_err(|e| format!("Invalid Hello JSON: {e}"))?;
                if val.get("op").and_then(Value::as_u64) == Some(10) {
                    if let Some(ms) = val
                        .pointer("/d/heartbeat_interval")
                        .and_then(Value::as_u64)
                    {
                        break ms;
                    }
                }
            }
            Some(Ok(Message::Close(f))) => return Err(format!("Gateway closed during Hello: {f:?}")),
            Some(Ok(_)) => continue,
            Some(Err(e)) => return Err(format!("Gateway error during Hello: {e}")),
            None => return Err("Gateway stream ended during Hello".to_string()),
        }
    };

    // Send OP 2 Identify
    let identify = json!({
        "op": 2,
        "d": {
            "token": config.token,
            "intents": GATEWAY_INTENTS,
            "properties": {
                "os": env::consts::OS,
                "browser": "discord-voice-always-on",
                "device": "discord-voice-always-on"
            }
        }
    });
    send_payload(&mut ws, &identify).await?;

    let heartbeat_interval = Duration::from_millis(hello_interval_ms.max(1000));
    let mut next_heartbeat = Instant::now() + heartbeat_interval;
    let mut last_seq: Option<u64> = None;

    let mut pending = PendingVoice::new();
    let mut active_voice: Option<ActiveVoiceTask> = None;
    let mut next_voice_gen: u64 = 1;
    let (voice_ended_tx, mut voice_ended_rx) = mpsc::unbounded_channel::<(u64, Result<(), String>)>();
    let mut rejoin_at: Option<Instant> = None;
    let mut voice_fail_attempts: u32 = 0;

    let guild_id_str = config.guild_id.to_string();
    let channel_id_str = config.voice_channel_id.to_string();

    loop {
        if *shutdown_rx.borrow() {
            break;
        }

        let rejoin_sleep = async {
            match rejoin_at {
                Some(deadline) => sleep_until(deadline).await,
                None => std::future::pending::<()>().await,
            }
        };

        tokio::select! {
            biased;

            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    break;
                }
            }

            _ = sleep_until(next_heartbeat) => {
                let hb = json!({ "op": 1, "d": last_seq });
                send_payload(&mut ws, &hb).await?;
                next_heartbeat = Instant::now() + heartbeat_interval;
            }

            _ = rejoin_sleep => {
                rejoin_at = None;
                println!(
                    "[Voice] Requesting join to channel {} in guild {}...",
                    config.voice_channel_id, config.guild_id
                );
                send_voice_state(
                    &mut ws,
                    config.guild_id,
                    Some(config.voice_channel_id),
                    config.self_mute,
                    config.self_deaf,
                ).await?;
            }

            Some((task_id, voice_res)) = voice_ended_rx.recv() => {
                if active_voice.as_ref().map(|v| v.task_id) != Some(task_id) {
                    continue;
                }
                active_voice = None;
                if *shutdown_rx.borrow() {
                    break;
                }
                if let Err(err) = voice_res {
                    eprintln!("[Voice] Session ended: {err}");
                    let backoff = (5u64.saturating_mul(1u64 << voice_fail_attempts.min(4))).min(60);
                    voice_fail_attempts = voice_fail_attempts.saturating_add(1);
                    eprintln!("[Voice] Rejoining in {backoff}s...");
                    pending.token = None;
                    pending.endpoint = None;
                    rejoin_at = Some(Instant::now() + Duration::from_secs(backoff));
                }
            }

            msg = ws.next() => {
                match msg {
                    Some(Ok(Message::Text(text))) => {
                        let Ok(val) = serde_json::from_str::<Value>(&text) else {
                            continue;
                        };
                        if let Some(s) = val.get("s").and_then(Value::as_u64) {
                            last_seq = Some(s);
                        }
                        match val.get("op").and_then(Value::as_u64) {
                            Some(0) => {
                                let event_name = val.get("t").and_then(Value::as_str).unwrap_or("");
                                let d = &val["d"];
                                match event_name {
                                    "READY" => {
                                        if let Some(id_str) = d.pointer("/user/id").and_then(Value::as_str) {
                                            if let Ok(uid) = id_str.parse::<u64>() {
                                                pending.user_id = Some(uid);
                                            }
                                        }
                                        let username = d.pointer("/user/username").and_then(Value::as_str).unwrap_or("bot");
                                        println!("[Bot] Logged in as {username}");
                                        println!(
                                            "[Voice] Joining channel {} in guild {}...",
                                            config.voice_channel_id, config.guild_id
                                        );
                                        send_voice_state(
                                            &mut ws,
                                            config.guild_id,
                                            Some(config.voice_channel_id),
                                            config.self_mute,
                                            config.self_deaf,
                                        ).await?;
                                    }
                                    "VOICE_STATE_UPDATE" => {
                                        let uid = d.get("user_id").and_then(Value::as_str).and_then(|s| s.parse::<u64>().ok());
                                        let gid = d.get("guild_id").and_then(Value::as_str);
                                        if uid != pending.user_id || gid != Some(guild_id_str.as_str()) {
                                            continue;
                                        }
                                        let ch = d.get("channel_id").and_then(Value::as_str);
                                        if ch == Some(channel_id_str.as_str()) {
                                            if let Some(sid) = d.get("session_id").and_then(Value::as_str) {
                                                let changed = pending.session_id.as_deref() != Some(sid);
                                                pending.session_id = Some(sid.to_string());
                                                if changed {
                                                    if let Some(info) = pending.build_info(config.guild_id, config.voice_channel_id) {
                                                        if let Some(old) = active_voice.take() {
                                                            old.stop().await;
                                                        }
                                                        voice_fail_attempts = 0;
                                                        let task_id = next_voice_gen;
                                                        next_voice_gen += 1;
                                                        active_voice = Some(spawn_voice_task(task_id, info, voice_ended_tx.clone()));
                                                    }
                                                }
                                            }
                                        } else {
                                            let reason = if ch.is_none() {
                                                "Bot was disconnected from voice"
                                            } else {
                                                "Bot was moved to another channel"
                                            };
                                            eprintln!("[Voice] {reason}. Rejoining in 2s...");
                                            if let Some(old) = active_voice.take() {
                                                old.stop().await;
                                            }
                                            pending.session_id = None;
                                            pending.token = None;
                                            pending.endpoint = None;
                                            rejoin_at = Some(Instant::now() + Duration::from_secs(2));
                                        }
                                    }
                                    "VOICE_SERVER_UPDATE" => {
                                        let gid = d.get("guild_id").and_then(Value::as_str);
                                        if gid != Some(guild_id_str.as_str()) {
                                            continue;
                                        }
                                        pending.token = d.get("token").and_then(Value::as_str).map(String::from);
                                        pending.endpoint = d.get("endpoint").and_then(Value::as_str).map(String::from);

                                        if let Some(info) = pending.build_info(config.guild_id, config.voice_channel_id) {
                                            if let Some(old) = active_voice.take() {
                                                old.stop().await;
                                            }
                                            voice_fail_attempts = 0;
                                            rejoin_at = None;
                                            let task_id = next_voice_gen;
                                            next_voice_gen += 1;
                                            active_voice = Some(spawn_voice_task(task_id, info, voice_ended_tx.clone()));
                                        }
                                    }
                                    _ => {}
                                }
                            }
                            Some(1) => {
                                let hb = json!({ "op": 1, "d": last_seq });
                                send_payload(&mut ws, &hb).await?;
                            }
                            Some(7) => {
                                if let Some(old) = active_voice.take() {
                                    old.stop().await;
                                }
                                return Err("Discord Gateway requested reconnect (OP 7)".to_string());
                            }
                            Some(9) => {
                                if let Some(old) = active_voice.take() {
                                    old.stop().await;
                                }
                                return Err("Discord Gateway invalid session (OP 9)".to_string());
                            }
                            _ => {}
                        }
                    }
                    Some(Ok(Message::Close(frame))) => {
                        if let Some(old) = active_voice.take() {
                            old.stop().await;
                        }
                        return Err(format!("Gateway WebSocket closed: {frame:?}"));
                    }
                    Some(Ok(_)) => {}
                    Some(Err(e)) => {
                        if let Some(old) = active_voice.take() {
                            old.stop().await;
                        }
                        return Err(format!("Gateway WebSocket error: {e}"));
                    }
                    None => {
                        if let Some(old) = active_voice.take() {
                            old.stop().await;
                        }
                        return Err("Gateway WebSocket stream ended".to_string());
                    }
                }
            }
        }
    }

    // Clean shutdown: leave voice and close gateway
    if let Some(old) = active_voice.take() {
        old.stop().await;
    }
    let _ = send_voice_state(&mut ws, config.guild_id, None, false, false).await;
    let _ = ws.close(None).await;
    Ok(())
}

async fn wait_for_shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut sigterm =
            signal(SignalKind::terminate()).expect("failed to install SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = sigterm.recv() => {}
        }
    }

    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    dotenvy::dotenv().ok();

    let config = match load_config() {
        Ok(cfg) => cfg,
        Err(err) => {
            eprintln!("[Config Error] {err}");
            eprintln!(
                "Copy .env.example to .env and fill in the required values (or set env vars in panel)."
            );
            process::exit(1);
        }
    };

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    tokio::spawn(async move {
        wait_for_shutdown_signal().await;
        println!("\n[Bot] Shutdown signal received, leaving voice cleanly...");
        let _ = shutdown_tx.send(true);
    });

    let mut attempt: u32 = 0;
    loop {
        if *shutdown_rx.borrow() {
            break;
        }

        match run_gateway_session(&config, shutdown_rx.clone()).await {
            Ok(()) => break,
            Err(err) => {
                eprintln!("[Gateway] Disconnected: {err}");
                let backoff = (5u64.saturating_mul(1u64 << attempt.min(4))).min(60);
                attempt = attempt.saturating_add(1);
                eprintln!("[Gateway] Reconnecting in {backoff}s...");

                let mut wait_rx = shutdown_rx.clone();
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(backoff)) => {}
                    _ = wait_rx.changed() => {
                        if *wait_rx.borrow() {
                            break;
                        }
                    }
                }
            }
        }
    }
}
