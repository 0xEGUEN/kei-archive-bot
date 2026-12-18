use std::{
    env,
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

use crate::{
    config::{activity_type_label, PresenceConfig},
    discord::{
        guild_cache,
        interactions::handle_interaction,
        mentions::handle_mention_message,
        rest::{refresh_guild_voice_channels, scan_guild_members_startup},
        slash_commands::{clear_global_commands, register_guild_commands},
    },
    music::lavalink,
    state::{AppState, BotCommand, VoiceStatus},
    voice::{run_voice_session, VoiceConnectionInfo},
};

const DISCORD_GATEWAY_URL: &str = "wss://gateway.discord.gg/?v=10&encoding=json";
// GUILDS (1 << 0) | GUILD_VOICE_STATES (1 << 7) | GUILD_MESSAGES (1 << 9) | DIRECT_MESSAGES (1 << 12)
const GATEWAY_INTENTS: u64 = (1 << 0) | (1 << 7) | (1 << 9) | (1 << 12);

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
    send_payload(ws, &json!({ "op": 3, "d": build_presence_object(p) })).await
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
        let mut handle = self.handle;
        if tokio::time::timeout(Duration::from_millis(600), &mut handle)
            .await
            .is_err()
        {
            handle.abort();
        }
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

pub async fn run_gateway_session(
    state: Arc<AppState>,
    http: HttpClient,
    cmd_rx: &mut mpsc::UnboundedReceiver<BotCommand>,
    mut shutdown_rx: watch::Receiver<bool>,
) -> Result<(), String> {
    if state.is_paused() {
        state.set_status(VoiceStatus::Paused);
    } else if state.target().is_some() {
        state.set_status(VoiceStatus::Connecting);
    } else {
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

    let initial_presence = state.get_presence();
    let identify = json!({
        "op": 2,
        "d": {
            "token": state.config.token,
            "intents": GATEWAY_INTENTS,
            "presence": build_presence_object(&initial_presence),
            "properties": {
                "os": env::consts::OS,
                "browser": "kei-bot",
                "device": "kei-bot"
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
    let mut ignore_null_voice_until: Option<Instant> = None;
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
                if last_heartbeat_sent.is_some() {
                    if let Some(old) = active_voice.take() {
                        old.stop().await;
                    }
                    return Err("Discord Gateway heartbeat ACK timeout (zombied connection)".to_string());
                }
                send_payload(&mut ws, &json!({ "op": 1, "d": last_seq })).await?;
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
                        state.persist_state();
                        state.set_status(VoiceStatus::Connecting);
                        rejoin_at = None;
                        if let Some(old) = active_voice.take() {
                            old.stop().await;
                        }
                        pending.session_id = None;
                        pending.token = None;
                        pending.endpoint = None;
                        state.log(format!("[UI] Reconnecting to voice channel {ch} in guild {gid}..."));
                        state.set_lavalink_voice_connected(false);
                        ignore_null_voice_until = Some(Instant::now() + Duration::from_secs(3));
                        let _ = send_voice_state(&mut ws, gid, None, state.is_muted(), state.is_deafened()).await;
                        tokio::time::sleep(Duration::from_millis(250)).await;
                        send_voice_state(&mut ws, gid, Some(ch), state.is_muted(), state.is_deafened()).await?;
                    }
                    BotCommand::Leave(fallback_gid) => {
                        state.paused.store(true, Ordering::Relaxed);
                        state.persist_state();
                        state.set_status(VoiceStatus::Paused);
                        rejoin_at = None;
                        state.send_music(crate::state::MusicCommand::Stop);
                        if let Some(old) = active_voice.take() {
                            old.stop().await;
                        }
                        pending.session_id = None;
                        pending.token = None;
                        pending.endpoint = None;
                        state.log("[UI] Leaving voice channel (paused).");
                        state.set_lavalink_voice_connected(false);
                        let primary_gid = state.guild_id();
                        if let Some(gid) = primary_gid {
                            lavalink::destroy_player(&http, &state, gid).await;
                            send_voice_state(&mut ws, gid, None, state.is_muted(), state.is_deafened()).await?;
                        }
                        if let Some(fgid) = fallback_gid {
                            if Some(fgid) != primary_gid {
                                lavalink::destroy_player(&http, &state, fgid).await;
                                let _ = send_voice_state(&mut ws, fgid, None, state.is_muted(), state.is_deafened()).await;
                            }
                        }
                    }
                    BotCommand::SetTarget { guild_id: new_gid, channel_id: new_ch } => {
                        let prev_gid = state.guild_id();
                        let prev_ch = state.channel_id();
                        let was_paused = state.is_paused();
                        if prev_gid == Some(new_gid)
                            && prev_ch == Some(new_ch)
                            && !was_paused
                            && matches!(state.get_status(), VoiceStatus::Connected { .. })
                        {
                            continue;
                        }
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
                                state.send_music(crate::state::MusicCommand::Stop);
                                lavalink::destroy_player(&http, &state, old_gid).await;
                                let _ = send_voice_state(&mut ws, old_gid, None, false, false).await;
                            } else if !was_paused {
                                // Intra-guild channel switch: disconnect cleanly first so Discord sends a fresh VOICE_SERVER_UPDATE
                                ignore_null_voice_until = Some(Instant::now() + Duration::from_secs(3));
                                let _ = send_voice_state(&mut ws, new_gid, None, state.is_muted(), state.is_deafened()).await;
                                tokio::time::sleep(Duration::from_millis(250)).await;
                            }
                        }
                        state.set_lavalink_voice_connected(false);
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
                            activity_type_label(p.activity_type),
                            p.activity_text
                        ));
                        send_presence_update(&mut ws, &p).await?;
                    }
                    BotCommand::LavalinkReady => {
                        if !state.is_paused() {
                            if let Some((gid, ch)) = state.target() {
                                if let Some(old) = active_voice.take() {
                                    old.stop().await;
                                }
                                // If we already have valid Discord voice credentials, hand them straight to Lavalink
                                // WITHOUT leaving/rejoining the voice channel!
                                if let Some(info) = pending.build_info(gid, ch) {
                                    state.log(format!(
                                        "[Lavalink] Handing existing voice session (ch {ch}) to Lavalink..."
                                    ));
                                    let http_l = http.clone();
                                    let st_l = Arc::clone(&state);
                                    tokio::spawn(async move {
                                        if let Err(err) = lavalink::update_player_voice(
                                            &http_l,
                                            &st_l,
                                            info.guild_id,
                                            info.channel_id,
                                            &info.session_id,
                                            &info.token,
                                            &info.endpoint,
                                        )
                                        .await
                                        {
                                            st_l.log_err(format!("[Lavalink] Voice handoff error: {err}"));
                                        }
                                    });
                                } else {
                                    // Not in voice yet -> send a single join (no leave!)
                                    rejoin_at = None;
                                    state.set_status(VoiceStatus::Connecting);
                                    state.log(format!(
                                        "[Lavalink] Joining voice channel {ch} in guild {gid}..."
                                    ));
                                    send_voice_state(
                                        &mut ws,
                                        gid,
                                        Some(ch),
                                        state.is_muted(),
                                        state.is_deafened(),
                                    )
                                    .await?;
                                }
                            }
                        }
                    }
                }
            }

            _ = rejoin_sleep => {
                rejoin_at = None;
                if !state.is_paused() {
                    if let Some((gid, ch)) = state.target() {
                        state.set_status(VoiceStatus::Connecting);
                        state.log(format!("[Voice] Requesting join to channel {ch} in guild {gid}..."));
                        if pending.token.is_none() || pending.endpoint.is_none() {
                            ignore_null_voice_until = Some(Instant::now() + Duration::from_secs(3));
                            let _ = send_voice_state(&mut ws, gid, None, state.is_muted(), state.is_deafened()).await;
                            tokio::time::sleep(Duration::from_millis(250)).await;
                        }
                        send_voice_state(&mut ws, gid, Some(ch), state.is_muted(), state.is_deafened()).await?;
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
                                                    crate::discord::rest::fetch_application_owners(&http_c, &st_c).await;
                                                    let _ = clear_global_commands(&http_c, &st_c, app_id).await;
                                                });
                                            }
                                        }

                                        if !state.is_paused() {
                                            if let Some((gid, ch)) = state.target() {
                                                if state.active_lavalink().is_some() {
                                                    state.log(format!("[Voice] Joining channel {ch} in guild {gid}..."));
                                                    send_voice_state(&mut ws, gid, Some(ch), state.is_muted(), state.is_deafened()).await?;
                                                } else {
                                                    state.log("[Voice] Waiting briefly for Lavalink before joining channel...");
                                                    rejoin_at = Some(Instant::now() + Duration::from_secs(2));
                                                }
                                            } else {
                                                state.set_status(VoiceStatus::Idle);
                                                state.log("[Bot] Standby mode: belum ada voice channel. Gunakan /voice atau tag @Bot #nama-voice di Discord!");
                                            }
                                        }
                                    }
                                    "GUILD_CREATE" => {
                                        if let Some((gid, active_text_channels)) =
                                            guild_cache::ingest_guild_create(&state, d)
                                        {
                                            if let Some(app_id) = state.application_id.read().ok().and_then(|g| *g) {
                                                let http_c = http.clone();
                                                let st_c = Arc::clone(&state);
                                                tokio::spawn(async move {
                                                    register_guild_commands(&http_c, &st_c, app_id, gid).await;
                                                });
                                            }
                                            let http_m = http.clone();
                                            let st_m = Arc::clone(&state);
                                            tokio::spawn(async move {
                                                scan_guild_members_startup(
                                                    &http_m,
                                                    &st_m,
                                                    gid,
                                                    active_text_channels,
                                                )
                                                .await;
                                            });
                                        }
                                    }
                                    "INTERACTION_CREATE" => {
                                        let http_c = http.clone();
                                        let st_c = Arc::clone(&state);
                                        let interaction = d.clone();
                                        tokio::spawn(async move {
                                            handle_interaction(http_c, st_c, interaction).await;
                                        });
                                    }
                                    "MESSAGE_CREATE" => {
                                        let http_c = http.clone();
                                        let st_c = Arc::clone(&state);
                                        let msg_val = d.clone();
                                        tokio::spawn(async move {
                                            if crate::antiphish::scanner::inspect_guild_message(
                                                &http_c, &st_c, &msg_val,
                                            )
                                            .await
                                            {
                                                return;
                                            }
                                            handle_mention_message(http_c, st_c, msg_val).await;
                                        });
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
                                                refresh_guild_voice_channels(&http_c, &st_c, gid).await;
                                            });
                                        }
                                    }
                                    "GUILD_UPDATE" => {
                                        crate::discord::guild_cache::ingest_guild_update(&state, d);
                                    }
                                    "GUILD_DELETE" => {
                                        crate::discord::guild_cache::ingest_guild_delete(&state, d);
                                    }
                                    "GUILD_ROLE_CREATE" | "GUILD_ROLE_UPDATE" => {
                                        crate::discord::guild_cache::ingest_guild_role_upsert(&state, d);
                                    }
                                    "GUILD_ROLE_DELETE" => {
                                        crate::discord::guild_cache::ingest_guild_role_delete(&state, d);
                                    }
                                    "VOICE_STATE_UPDATE" => {
                                        let uid = d.get("user_id").and_then(Value::as_str).and_then(|s| s.parse::<u64>().ok());
                                        let gid = d.get("guild_id").and_then(Value::as_str).and_then(|s| s.parse::<u64>().ok());
                                        let ch_opt = d.get("channel_id").and_then(Value::as_str).and_then(|s| s.parse::<u64>().ok());
                                        let is_bot_user = d
                                            .pointer("/member/user/bot")
                                            .and_then(Value::as_bool)
                                            .unwrap_or(false);

                                        if let (Some(member), Some(user)) =
                                            (d.get("member"), d.pointer("/member/user"))
                                        {
                                            let bot_id = state.bot_id.read().ok().and_then(|g| *g);
                                            guild_cache::cache_user_profile(
                                                &state,
                                                gid,
                                                0,
                                                user,
                                                Some(member),
                                                bot_id,
                                            );
                                        }

                                        if let (Some(g), Some(u)) = (gid, uid) {
                                            if let Ok(mut user_vc) = state.user_voice_channels.write() {
                                                if is_bot_user {
                                                    user_vc.remove(&(g, u));
                                                } else if let Some(c) = ch_opt {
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
                                            ignore_null_voice_until = None;
                                            if let Some(sid) = d.get("session_id").and_then(Value::as_str) {
                                                let changed = pending.session_id.as_deref() != Some(sid);
                                                pending.session_id = Some(sid.to_string());
                                                if changed {
                                                    if let Some(info) = pending.build_info(target_gid, target_ch) {
                                                        if let Some(old) = active_voice.take() {
                                                            old.stop().await;
                                                        }
                                                        voice_fail_attempts = 0;
                                                        if state.active_lavalink().is_some() {
                                                            let http_l = http.clone();
                                                            let st_l = Arc::clone(&state);
                                                            tokio::spawn(async move {
                                                                if let Err(err) = lavalink::update_player_voice(
                                                                    &http_l,
                                                                    &st_l,
                                                                    info.guild_id,
                                                                    info.channel_id,
                                                                    &info.session_id,
                                                                    &info.token,
                                                                    &info.endpoint,
                                                                )
                                                                .await
                                                                {
                                                                    st_l.log_err(format!("[Lavalink] Voice update error: {err}"));
                                                                }
                                                            });
                                                        } else {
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
                                            }
                                        } else {
                                            if ch_opt.is_none()
                                                && ignore_null_voice_until
                                                    .map(|until| Instant::now() < until)
                                                    .unwrap_or(false)
                                            {
                                                continue;
                                            }
                                            state.set_lavalink_voice_connected(false);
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
                                            if state.active_lavalink().is_some() {
                                                let http_l = http.clone();
                                                let st_l = Arc::clone(&state);
                                                tokio::spawn(async move {
                                                    if let Err(err) = lavalink::update_player_voice(
                                                        &http_l,
                                                        &st_l,
                                                        info.guild_id,
                                                        info.channel_id,
                                                        &info.session_id,
                                                        &info.token,
                                                        &info.endpoint,
                                                    )
                                                    .await
                                                    {
                                                        st_l.log_err(format!("[Lavalink] Voice update error: {err}"));
                                                    }
                                                });
                                            } else {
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
                                    _ => {}
                                }
                            }
                            Some(1) => {
                                send_payload(&mut ws, &json!({ "op": 1, "d": last_seq })).await?;
                                last_heartbeat_sent = Some(Instant::now());
                                next_heartbeat = Instant::now() + heartbeat_interval;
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
        lavalink::destroy_player(&http, &state, gid).await;
        let _ = send_voice_state(&mut ws, gid, None, false, false).await;
    }
    let _ = ws.close(None).await;
    Ok(())
}
