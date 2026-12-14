mod discord_ui;
mod music;
mod state;
mod voice;
mod web;

use std::{
    collections::HashMap,
    env, process,
    sync::{atomic::Ordering, Arc},
    time::Duration,
};

use futures_util::{SinkExt, StreamExt};
use reqwest::Client as HttpClient;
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

use state::{load_config, AppState, BotCommand, PresenceConfig, VoiceStatus};
use voice::{run_voice_session, VoiceConnectionInfo};

const DISCORD_GATEWAY_URL: &str = "wss://gateway.discord.gg/?v=10&encoding=json";
// GUILDS (1 << 0) | GUILD_VOICE_STATES (1 << 7) | GUILD_MESSAGES (1 << 9)
const GATEWAY_INTENTS: u64 = (1 << 0) | (1 << 7) | (1 << 9);

type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

async fn send_payload(ws: &mut WsStream, value: &Value) -> Result<(), String> {
    ws.send(Message::text(value.to_string()))
        .await
        .map_err(|e| format!("Gateway send error: {e}"))
}

fn build_presence_object(p: &PresenceConfig) -> Value {
    let activities = if p.activity_text.trim().is_empty() {
        json!([])
    } else if p.activity_type == 4 {
        json!([{
            "name": p.activity_text,
            "type": 4,
            "state": p.activity_text
        }])
    } else {
        json!([{
            "name": p.activity_text,
            "type": p.activity_type
        }])
    };

    json!({
        "since": Value::Null,
        "activities": activities,
        "status": p.online_status,
        "afk": false
    })
}

async fn send_presence_update(ws: &mut WsStream, p: &PresenceConfig) -> Result<(), String> {
    let payload = json!({
        "op": 3,
        "d": build_presence_object(p)
    });
    send_payload(ws, &payload).await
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
    state: Arc<AppState>,
    ended_tx: mpsc::UnboundedSender<(u64, Result<(), String>)>,
) -> ActiveVoiceTask {
    let (cancel_tx, cancel_rx) = watch::channel(false);
    let handle = tokio::spawn(async move {
        let res = run_voice_session(info, state, cancel_rx).await;
        let _ = ended_tx.send((task_id, res));
    });
    ActiveVoiceTask {
        task_id,
        cancel_tx,
        handle,
    }
}

fn ingest_guild_create(state: &AppState, d: &Value) -> Option<u64> {
    let guild_id = d.get("id").and_then(Value::as_str)?.parse::<u64>().ok()?;

    if let Some(name) = d.get("name").and_then(Value::as_str) {
        if let Ok(mut names) = state.guild_names.write() {
            names.insert(guild_id, name.to_string());
        }
    }

    if let Some(owner_id) = d
        .get("owner_id")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok())
    {
        if let Ok(mut owners) = state.guild_owners.write() {
            owners.insert(guild_id, owner_id);
        }
    }

    if let Some(roles) = d.get("roles").and_then(Value::as_array) {
        let mut map = HashMap::new();
        for role in roles {
            if let (Some(rid), Some(perms)) = (
                role.get("id")
                    .and_then(Value::as_str)
                    .and_then(|s| s.parse::<u64>().ok()),
                role.get("permissions")
                    .and_then(Value::as_str)
                    .and_then(|s| s.parse::<u64>().ok()),
            ) {
                map.insert(rid, perms);
            }
        }
        if let Ok(mut all_roles) = state.guild_roles.write() {
            all_roles.insert(guild_id, map);
        }
    }

    if let Some(channels) = d.get("channels").and_then(Value::as_array) {
        discord_ui::store_voice_channels_from_slice(state, guild_id, channels);
    }

    if let Some(vstates) = d.get("voice_states").and_then(Value::as_array) {
        if let Ok(mut user_vc) = state.user_voice_channels.write() {
            for vs in vstates {
                let uid = vs
                    .get("user_id")
                    .and_then(Value::as_str)
                    .and_then(|s| s.parse::<u64>().ok());
                let cid = vs
                    .get("channel_id")
                    .and_then(Value::as_str)
                    .and_then(|s| s.parse::<u64>().ok());
                if let Some(u) = uid {
                    if let Some(c) = cid {
                        user_vc.insert((guild_id, u), c);
                    } else {
                        user_vc.remove(&(guild_id, u));
                    }
                }
            }
        }
    }

    Some(guild_id)
}

async fn run_gateway_session(
    state: Arc<AppState>,
    http: HttpClient,
    cmd_rx: &mut mpsc::UnboundedReceiver<BotCommand>,
    mut shutdown_rx: watch::Receiver<bool>,
) -> Result<(), String> {
    if state.target().is_some() && !state.is_paused() {
        state.set_status(VoiceStatus::Connecting);
    } else if state.target().is_none() {
        state.set_status(VoiceStatus::Idle);
    }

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

    // Send OP 2 Identify with initial presence
    let initial_presence = state.get_presence();
    let identify = json!({
        "op": 2,
        "d": {
            "token": state.config.token,
            "intents": GATEWAY_INTENTS,
            "presence": build_presence_object(&initial_presence),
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
    let mut last_heartbeat_sent: Option<Instant> = None;
    let mut last_seq: Option<u64> = None;

    let mut pending = PendingVoice::new();
    let mut active_voice: Option<ActiveVoiceTask> = None;
    let mut next_voice_gen: u64 = 1;
    let (voice_ended_tx, mut voice_ended_rx) = mpsc::unbounded_channel::<(u64, Result<(), String>)>();
    let mut rejoin_at: Option<Instant> = None;
    let mut voice_fail_attempts: u32 = 0;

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
                last_heartbeat_sent = Some(Instant::now());
                next_heartbeat = Instant::now() + heartbeat_interval;
            }

            Some(cmd) = cmd_rx.recv() => {
                match cmd {
                    BotCommand::JoinOrReconnect => {
                        let Some((gid, ch)) = state.target() else {
                            continue;
                        };
                        state.paused.store(false, Ordering::Relaxed);
                        state.set_status(VoiceStatus::Connecting);
                        rejoin_at = None;
                        if let Some(old) = active_voice.take() {
                            old.stop().await;
                        }
                        pending.session_id = None;
                        pending.token = None;
                        pending.endpoint = None;
                        state.log(format!("[UI] Reconnecting to voice channel {ch} in guild {gid}..."));
                        let _ = send_voice_state(&mut ws, gid, None, state.is_muted(), state.is_deafened()).await;
                        tokio::time::sleep(Duration::from_millis(250)).await;
                        send_voice_state(&mut ws, gid, Some(ch), state.is_muted(), state.is_deafened()).await?;
                    }
                    BotCommand::Leave => {
                        state.paused.store(true, Ordering::Relaxed);
                        state.set_status(VoiceStatus::Paused);
                        rejoin_at = None;
                        if let Some(old) = active_voice.take() {
                            old.stop().await;
                        }
                        pending.session_id = None;
                        pending.token = None;
                        pending.endpoint = None;
                        state.log("[UI] Leaving voice channel (paused).");
                        if let Some(gid) = state.guild_id() {
                            send_voice_state(&mut ws, gid, None, state.is_muted(), state.is_deafened()).await?;
                        }
                    }
                    BotCommand::SetTarget { guild_id: new_gid, channel_id: new_ch } => {
                        let prev_gid = state.guild_id();
                        state.target_guild_id.store(new_gid, Ordering::Relaxed);
                        state.target_channel_id.store(new_ch, Ordering::Relaxed);
                        state.paused.store(false, Ordering::Relaxed);
                        state.persist_state();
                        state.set_status(VoiceStatus::Connecting);
                        rejoin_at = None;
                        if let Some(old) = active_voice.take() {
                            old.stop().await;
                        }
                        if let Some(old_gid) = prev_gid {
                            if old_gid != new_gid {
                                let _ = send_voice_state(&mut ws, old_gid, None, false, false).await;
                            }
                        }
                        pending.session_id = None;
                        pending.token = None;
                        pending.endpoint = None;
                        state.log(format!("[UI] Switching voice channel to {new_ch} in guild {new_gid}..."));
                        send_voice_state(&mut ws, new_gid, Some(new_ch), state.is_muted(), state.is_deafened()).await?;
                    }
                    BotCommand::ToggleMute => {
                        let new_val = !state.is_muted();
                        state.self_mute.store(new_val, Ordering::Relaxed);
                        state.persist_state();
                        state.log(format!("[UI] Mute set to {new_val}."));
                        if !state.is_paused() {
                            if let Some((gid, ch)) = state.target() {
                                send_voice_state(&mut ws, gid, Some(ch), new_val, state.is_deafened()).await?;
                            }
                        }
                    }
                    BotCommand::SetMute(new_val) => {
                        state.self_mute.store(new_val, Ordering::Relaxed);
                        state.persist_state();
                        if !state.is_paused() {
                            if let Some((gid, ch)) = state.target() {
                                send_voice_state(&mut ws, gid, Some(ch), new_val, state.is_deafened()).await?;
                            }
                        }
                    }
                    BotCommand::ToggleDeaf => {
                        let new_val = !state.is_deafened();
                        state.self_deaf.store(new_val, Ordering::Relaxed);
                        state.persist_state();
                        state.log(format!("[UI] Deafen set to {new_val}."));
                        if !state.is_paused() {
                            if let Some((gid, ch)) = state.target() {
                                send_voice_state(&mut ws, gid, Some(ch), state.is_muted(), new_val).await?;
                            }
                        }
                    }
                    BotCommand::UpdatePresence(p) => {
                        if let Ok(mut guard) = state.presence.write() {
                            *guard = p.clone();
                        }
                        state.persist_state();
                        state.log(format!(
                            "[Status] Updated presence -> {} | {} {}",
                            p.online_status,
                            state::activity_type_label(p.activity_type),
                            p.activity_text
                        ));
                        send_presence_update(&mut ws, &p).await?;
                    }
                }
            }

            _ = rejoin_sleep => {
                rejoin_at = None;
                if !state.is_paused() {
                    if let Some((gid, ch)) = state.target() {
                        state.set_status(VoiceStatus::Connecting);
                        state.log(format!("[Voice] Requesting join to channel {ch} in guild {gid}..."));
                        send_voice_state(
                            &mut ws,
                            gid,
                            Some(ch),
                            state.is_muted(),
                            state.is_deafened(),
                        ).await?;
                    }
                }
            }

            Some((task_id, voice_res)) = voice_ended_rx.recv() => {
                if active_voice.as_ref().map(|v| v.task_id) != Some(task_id) {
                    continue;
                }
                active_voice = None;
                if *shutdown_rx.borrow() || state.is_paused() || state.target().is_none() {
                    continue;
                }
                if let Err(err) = voice_res {
                    state.set_status(VoiceStatus::Disconnected { reason: err.clone() });
                    state.log_err(format!("[Voice] Session ended: {err}"));
                    let backoff = (5u64.saturating_mul(1u64 << voice_fail_attempts.min(4))).min(60);
                    voice_fail_attempts = voice_fail_attempts.saturating_add(1);
                    state.log(format!("[Voice] Rejoining in {backoff}s..."));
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
                                                if let Ok(mut g) = state.bot_id.write() {
                                                    *g = Some(uid);
                                                }
                                                if let Some(av) = d.pointer("/user/avatar").and_then(Value::as_str) {
                                                    if let Ok(mut g) = state.bot_avatar_url.write() {
                                                        *g = Some(format!("https://cdn.discordapp.com/avatars/{uid}/{av}.png"));
                                                    }
                                                }
                                            }
                                        }
                                        let username = d.pointer("/user/username").and_then(Value::as_str).unwrap_or("bot");
                                        if let Ok(mut g) = state.bot_username.write() {
                                            *g = username.to_string();
                                        }
                                        state.log(format!("[Bot] Logged in as {username}"));

                                        if let Some(app_str) = d.pointer("/application/id").and_then(Value::as_str) {
                                            if let Ok(app_id) = app_str.parse::<u64>() {
                                                if let Ok(mut g) = state.application_id.write() {
                                                    *g = Some(app_id);
                                                }
                                                let http_c = http.clone();
                                                let st_c = Arc::clone(&state);
                                                tokio::spawn(async move {
                                                    let _ = discord_ui::clear_global_commands(&http_c, &st_c, app_id).await;
                                                });
                                            }
                                        }

                                        if !state.is_paused() {
                                            if let Some((gid, ch)) = state.target() {
                                                state.log(format!("[Voice] Joining channel {ch} in guild {gid}..."));
                                                send_voice_state(
                                                    &mut ws,
                                                    gid,
                                                    Some(ch),
                                                    state.is_muted(),
                                                    state.is_deafened(),
                                                ).await?;
                                            } else {
                                                state.set_status(VoiceStatus::Idle);
                                                state.log("[Bot] Standby mode: belum ada voice channel. Gunakan /voice atau tag @Bot #nama-voice di Discord!");
                                            }
                                        }
                                    }
                                    "GUILD_CREATE" => {
                                        if let Some(gid) = ingest_guild_create(&state, d) {
                                            if let Some(app_id) = state.application_id.read().ok().and_then(|g| *g) {
                                                let http_c = http.clone();
                                                let st_c = Arc::clone(&state);
                                                tokio::spawn(async move {
                                                    discord_ui::register_guild_commands(&http_c, &st_c, app_id, gid).await;
                                                });
                                            }
                                        }
                                    }
                                    "INTERACTION_CREATE" => {
                                        let http_c = http.clone();
                                        let st_c = Arc::clone(&state);
                                        let interaction = d.clone();
                                        tokio::spawn(async move {
                                            discord_ui::handle_interaction(http_c, st_c, interaction).await;
                                        });
                                    }
                                    "MESSAGE_CREATE" => {
                                        if d.get("guild_id").is_some() {
                                            let http_c = http.clone();
                                            let st_c = Arc::clone(&state);
                                            let msg_val = d.clone();
                                            tokio::spawn(async move {
                                                discord_ui::handle_mention_message(http_c, st_c, msg_val).await;
                                            });
                                        }
                                    }
                                    "CHANNEL_CREATE" | "CHANNEL_UPDATE" | "CHANNEL_DELETE" => {
                                        if let Some(gid) = d
                                            .get("guild_id")
                                            .and_then(Value::as_str)
                                            .and_then(|s| s.parse::<u64>().ok())
                                        {
                                            let http_c = http.clone();
                                            let st_c = Arc::clone(&state);
                                            tokio::spawn(async move {
                                                discord_ui::refresh_guild_voice_channels(&http_c, &st_c, gid).await;
                                            });
                                        }
                                    }
                                    "VOICE_STATE_UPDATE" => {
                                        let uid = d.get("user_id").and_then(Value::as_str).and_then(|s| s.parse::<u64>().ok());
                                        let gid = d.get("guild_id").and_then(Value::as_str).and_then(|s| s.parse::<u64>().ok());
                                        let ch_opt = d.get("channel_id").and_then(Value::as_str).and_then(|s| s.parse::<u64>().ok());

                                        // Track all users' voice channels so `@Bot join` knows where the user is
                                        if let (Some(g), Some(u)) = (gid, uid) {
                                            if let Ok(mut user_vc) = state.user_voice_channels.write() {
                                                if let Some(c) = ch_opt {
                                                    user_vc.insert((g, u), c);
                                                } else {
                                                    user_vc.remove(&(g, u));
                                                }
                                            }
                                        }

                                        let Some((target_gid, target_ch)) = state.target() else {
                                            continue;
                                        };
                                        if uid != pending.user_id || gid != Some(target_gid) {
                                            continue;
                                        }

                                        if state.is_paused() {
                                            if ch_opt.is_none() {
                                                state.set_status(VoiceStatus::Paused);
                                            }
                                            continue;
                                        }

                                        if ch_opt == Some(target_ch) {
                                            if let Some(sid) = d.get("session_id").and_then(Value::as_str) {
                                                let changed = pending.session_id.as_deref() != Some(sid);
                                                pending.session_id = Some(sid.to_string());
                                                if changed {
                                                    if let Some(info) = pending.build_info(target_gid, target_ch) {
                                                        if let Some(old) = active_voice.take() {
                                                            old.stop().await;
                                                        }
                                                        voice_fail_attempts = 0;
                                                        let task_id = next_voice_gen;
                                                        next_voice_gen += 1;
                                                        active_voice = Some(spawn_voice_task(
                                                            task_id,
                                                            info,
                                                            Arc::clone(&state),
                                                            voice_ended_tx.clone(),
                                                        ));
                                                    }
                                                }
                                            }
                                        } else {
                                            let reason = if ch_opt.is_none() {
                                                "Bot was disconnected from voice"
                                            } else {
                                                "Bot was moved to another channel"
                                            };
                                            state.set_status(VoiceStatus::Disconnected { reason: reason.to_string() });
                                            state.log_err(format!("[Voice] {reason}. Rejoining in 2s..."));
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
                                        let Some((target_gid, target_ch)) = state.target() else {
                                            continue;
                                        };
                                        let gid = d.get("guild_id").and_then(Value::as_str).and_then(|s| s.parse::<u64>().ok());
                                        if gid != Some(target_gid) || state.is_paused() {
                                            continue;
                                        }
                                        pending.token = d.get("token").and_then(Value::as_str).map(String::from);
                                        pending.endpoint = d.get("endpoint").and_then(Value::as_str).map(String::from);

                                        if let Some(info) = pending.build_info(target_gid, target_ch) {
                                            if let Some(old) = active_voice.take() {
                                                old.stop().await;
                                            }
                                            voice_fail_attempts = 0;
                                            rejoin_at = None;
                                            let task_id = next_voice_gen;
                                            next_voice_gen += 1;
                                            active_voice = Some(spawn_voice_task(
                                                task_id,
                                                info,
                                                Arc::clone(&state),
                                                voice_ended_tx.clone(),
                                            ));
                                        }
                                    }
                                    _ => {}
                                }
                            }
                            Some(1) => {
                                let hb = json!({ "op": 1, "d": last_seq });
                                send_payload(&mut ws, &hb).await?;
                                last_heartbeat_sent = Some(Instant::now());
                            }
                            Some(11) => {
                                if let Some(sent) = last_heartbeat_sent.take() {
                                    state.set_ping_ms(sent.elapsed().as_millis() as u64);
                                }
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

    if let Some(old) = active_voice.take() {
        old.stop().await;
    }
    if let Some(gid) = state.guild_id() {
        let _ = send_voice_state(&mut ws, gid, None, false, false).await;
    }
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
                "Copy .env.example to .env and fill in DISCORD_TOKEN (or set env vars in panel)."
            );
            process::exit(1);
        }
    };

    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
    let (music_tx, music_rx) = mpsc::unbounded_channel();
    let (opus_tx, opus_rx) = mpsc::channel(50);
    let state = Arc::new(AppState::new(config, cmd_tx, music_tx, opus_rx));
    let http = discord_ui::build_http_client();

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    web::spawn_web_server(Arc::clone(&state), http.clone(), shutdown_rx.clone());
    music::spawn_music_player(
        Arc::clone(&state),
        http.clone(),
        opus_tx,
        music_rx,
        shutdown_rx.clone(),
    );

    let shutdown_state = Arc::clone(&state);
    tokio::spawn(async move {
        wait_for_shutdown_signal().await;
        shutdown_state.log("[Bot] Shutdown signal received, leaving voice cleanly...");
        let _ = shutdown_tx.send(true);
    });

    let mut attempt: u32 = 0;
    loop {
        if *shutdown_rx.borrow() {
            break;
        }

        match run_gateway_session(
            Arc::clone(&state),
            http.clone(),
            &mut cmd_rx,
            shutdown_rx.clone(),
        )
        .await
        {
            Ok(()) => break,
            Err(err) => {
                if !state.is_paused() && state.target().is_some() {
                    state.set_status(VoiceStatus::Disconnected {
                        reason: err.clone(),
                    });
                }
                state.log_err(format!("[Gateway] Disconnected: {err}"));
                let backoff = (5u64.saturating_mul(1u64 << attempt.min(4))).min(60);
                attempt = attempt.saturating_add(1);
                state.log(format!("[Gateway] Reconnecting in {backoff}s..."));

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
