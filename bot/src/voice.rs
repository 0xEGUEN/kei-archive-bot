use std::{
    collections::{HashMap, HashSet},
    net::IpAddr,
    num::{NonZeroU16, Wrapping},
    str::FromStr,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use aes_gcm::{aead::AeadInPlace, Aes256Gcm, KeyInit};
use chacha20poly1305::XChaCha20Poly1305;
use futures_util::{SinkExt, StreamExt};
use serenity_voice_model::{
    constants::GATEWAY_VERSION,
    deserialize_binary_event,
    id::{GuildId as VoiceGuildId, UserId as VoiceUserId},
    payload::{
        DaveMlsCommitWelcome, DaveMlsInvalidCommitWelcome, DaveMlsKeyPackage,
        DaveMlsProposalsOperationType, DaveTransitionReady, Heartbeat, Identify, SelectProtocol,
        Speaking,
    },
    serialize_binary_event, Event as VoiceEvent, ProtocolData, SpeakingState,
};
use tokio::{
    net::{TcpStream, UdpSocket},
    sync::watch,
    time::{interval, sleep_until, timeout, Instant, MissedTickBehavior},
};
use tokio_tungstenite::{
    tungstenite::{protocol::WebSocketConfig, Message},
    MaybeTlsStream, WebSocketStream,
};

use crate::state::{AppState, VoiceStatus};

type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

const PREFERRED_MODES: [&str; 2] = [
    "aead_aes256_gcm_rtpsize",
    "aead_xchacha20_poly1305_rtpsize",
];
const SILENT_FRAME: [u8; 3] = [0xF8, 0xFF, 0xFE];

#[derive(Clone, Debug)]
pub struct VoiceConnectionInfo {
    pub guild_id: u64,
    pub channel_id: u64,
    pub user_id: u64,
    pub session_id: String,
    pub token: String,
    pub endpoint: String,
}

enum TransportCipher {
    Aes256Gcm(Box<Aes256Gcm>),
    XChaCha20Poly1305(Box<XChaCha20Poly1305>),
}

impl TransportCipher {
    fn from_mode(mode: &str, key: &[u8]) -> Result<Self, String> {
        match mode {
            "aead_aes256_gcm_rtpsize" => Aes256Gcm::new_from_slice(key)
                .map(|c| Self::Aes256Gcm(Box::new(c)))
                .map_err(|_| "Invalid AES-256-GCM secret key length".to_string()),
            "aead_xchacha20_poly1305_rtpsize" => XChaCha20Poly1305::new_from_slice(key)
                .map(|c| Self::XChaCha20Poly1305(Box::new(c)))
                .map_err(|_| "Invalid XChaCha20-Poly1305 secret key length".to_string()),
            other => Err(format!("Unsupported transport encryption mode: {other}")),
        }
    }

    fn encrypt_rtp_packet(
        &self,
        ssrc: u32,
        seq: u16,
        timestamp: u32,
        nonce_val: u32,
        payload: &[u8],
    ) -> Result<Vec<u8>, String> {
        let mut header = [0u8; 12];
        header[0] = 0x80; // RTP v2
        header[1] = 0x78; // Payload type 120 (Opus)
        header[2..4].copy_from_slice(&seq.to_be_bytes());
        header[4..8].copy_from_slice(&timestamp.to_be_bytes());
        header[8..12].copy_from_slice(&ssrc.to_be_bytes());

        let nonce_be = nonce_val.to_be_bytes();
        let mut body = payload.to_vec();

        let tag_bytes: [u8; 16] = match self {
            Self::Aes256Gcm(cipher) => {
                let mut nonce = aes_gcm::Nonce::default();
                nonce[..4].copy_from_slice(&nonce_be);
                let tag = cipher
                    .encrypt_in_place_detached(&nonce, &header, &mut body)
                    .map_err(|_| "AES-GCM encrypt failed".to_string())?;
                tag.into()
            }
            Self::XChaCha20Poly1305(cipher) => {
                let mut nonce = chacha20poly1305::XNonce::default();
                nonce[..4].copy_from_slice(&nonce_be);
                let tag = cipher
                    .encrypt_in_place_detached(&nonce, &header, &mut body)
                    .map_err(|_| "XChaCha20 encrypt failed".to_string())?;
                tag.into()
            }
        };

        let mut pkt = Vec::with_capacity(12 + body.len() + 16 + 4);
        pkt.extend_from_slice(&header);
        pkt.extend_from_slice(&body);
        pkt.extend_from_slice(&tag_bytes);
        pkt.extend_from_slice(&nonce_be);
        Ok(pkt)
    }
}

async fn send_json(ws: &mut WsStream, event: &VoiceEvent) -> Result<(), String> {
    let payload = serde_json::to_string(event).map_err(|e| format!("JSON encode error: {e}"))?;
    ws.send(Message::text(payload))
        .await
        .map_err(|e| format!("WebSocket send error: {e}"))
}

async fn send_binary(ws: &mut WsStream, event: &VoiceEvent) -> Result<(), String> {
    let payload = serialize_binary_event(event).map_err(|e| format!("Binary encode error: {e}"))?;
    ws.send(Message::binary(payload))
        .await
        .map_err(|e| format!("WebSocket binary send error: {e}"))
}

async fn recv_event(ws: &mut WsStream) -> Result<Option<VoiceEvent>, String> {
    match ws.next().await {
        Some(Ok(Message::Text(text))) => Ok(serde_json::from_str::<VoiceEvent>(&text).ok()),
        Some(Ok(Message::Binary(bytes))) => Ok(deserialize_binary_event(&bytes).ok()),
        Some(Ok(Message::Close(frame))) => Err(format!("Voice WebSocket closed: {frame:?}")),
        Some(Ok(_)) => Ok(None),
        Some(Err(e)) => Err(format!("Voice WebSocket error: {e}")),
        None => Err("Voice WebSocket stream ended".to_string()),
    }
}

async fn udp_ip_discovery(ip: IpAddr, port: u16, ssrc: u32) -> Result<(UdpSocket, IpAddr, u16), String> {
    let udp = UdpSocket::bind("0.0.0.0:0")
        .await
        .map_err(|e| format!("UDP bind error: {e}"))?;
    udp.connect((ip, port))
        .await
        .map_err(|e| format!("UDP connect error: {e}"))?;

    let mut req = [0u8; 74];
    req[0..2].copy_from_slice(&1u16.to_be_bytes());
    req[2..4].copy_from_slice(&70u16.to_be_bytes());
    req[4..8].copy_from_slice(&ssrc.to_be_bytes());

    udp.send(&req)
        .await
        .map_err(|e| format!("UDP discovery send error: {e}"))?;

    let mut resp = [0u8; 74];
    let len = timeout(Duration::from_secs(10), udp.recv(&mut resp))
        .await
        .map_err(|_| "UDP IP discovery timed out".to_string())?
        .map_err(|e| format!("UDP discovery recv error: {e}"))?;

    if len < 74 || u16::from_be_bytes([resp[0], resp[1]]) != 2 {
        return Err("Invalid UDP IP discovery response".to_string());
    }

    let ip_bytes = &resp[8..72];
    let nul_pos = ip_bytes
        .iter()
        .position(|&b| b == 0)
        .ok_or_else(|| "Malformed IP in UDP discovery response".to_string())?;
    let ip_str = std::str::from_utf8(&ip_bytes[..nul_pos])
        .map_err(|_| "Invalid UTF-8 IP in UDP discovery response".to_string())?;
    let external_ip =
        IpAddr::from_str(ip_str).map_err(|_| format!("Invalid IP '{ip_str}' in discovery"))?;
    let external_port = u16::from_be_bytes([resp[72], resp[73]]);

    Ok((udp, external_ip, external_port))
}

struct DaveState {
    user_id: u64,
    channel_id: u64,
    session: Option<davey::DaveSession>,
    protocol_version: u16,
    pending_transitions: HashMap<u16, u16>,
    recognized_user_ids: HashSet<VoiceUserId>,
    state: Arc<AppState>,
}

impl DaveState {
    fn new(
        user_id: u64,
        channel_id: u64,
        protocol_version: u16,
        session: Option<davey::DaveSession>,
        state: Arc<AppState>,
    ) -> Self {
        let mut recognized_user_ids = HashSet::new();
        recognized_user_ids.insert(VoiceUserId(user_id));

        Self {
            user_id,
            channel_id,
            session,
            protocol_version,
            pending_transitions: HashMap::new(),
            recognized_user_ids,
            state,
        }
    }

    fn encrypt_opus(&mut self, frame: &[u8]) -> Vec<u8> {
        if self.protocol_version != 0 {
            if let Some(ref mut session) = self.session {
                if session.is_ready() {
                    if let Ok(enc) = session.encrypt_opus(frame) {
                        return enc.into_owned();
                    }
                }
            }
        }
        frame.to_vec()
    }

    async fn reinit(&mut self, ws: &mut WsStream) -> Result<(), String> {
        if let Some(version) = NonZeroU16::new(self.protocol_version) {
            let key_package = if let Some(ref mut session) = self.session {
                session
                    .reinit(version, self.user_id, self.channel_id, None)
                    .map_err(|e| format!("DAVE reinit error: {e:?}"))?;
                session
                    .create_key_package()
                    .map_err(|e| format!("DAVE key package error: {e:?}"))?
            } else {
                let mut session =
                    davey::DaveSession::new(version, self.user_id, self.channel_id, None)
                        .map_err(|e| format!("DAVE init error: {e:?}"))?;
                let kp = session
                    .create_key_package()
                    .map_err(|e| format!("DAVE key package error: {e:?}"))?;
                self.session = Some(session);
                kp
            };

            send_binary(
                ws,
                &VoiceEvent::DaveMlsKeyPackage(DaveMlsKeyPackage { key_package }),
            )
            .await?;
        } else if let Some(ref mut session) = self.session {
            let _ = session.reset();
            session.set_passthrough_mode(true, Some(10));
        }

        Ok(())
    }

    fn execute_transition(&mut self, transition_id: u16) {
        let Some(new_version) = self.pending_transitions.remove(&transition_id) else {
            return;
        };
        let old_version = self.protocol_version;
        self.protocol_version = new_version;

        if transition_id > 0 && old_version == 0 && new_version != 0 {
            if let Some(ref mut session) = self.session {
                session.set_passthrough_mode(true, Some(10));
            }
        }
    }

    async fn handle_event(&mut self, ws: &mut WsStream, event: VoiceEvent) -> Result<(), String> {
        match event {
            VoiceEvent::ClientsConnect(ev) => {
                self.recognized_user_ids.extend(ev.user_ids);
            }
            VoiceEvent::ClientDisconnect(ev) => {
                self.recognized_user_ids.remove(&ev.user_id);
            }
            VoiceEvent::DavePrepareTransition(ev) => {
                self.pending_transitions
                    .insert(ev.transition_id, ev.protocol_version);

                if ev.transition_id == 0 {
                    self.execute_transition(ev.transition_id);
                } else if ev.protocol_version == 0 {
                    if let Some(ref mut session) = self.session {
                        session.set_passthrough_mode(true, Some(120));
                    }
                    send_json(
                        ws,
                        &VoiceEvent::from(DaveTransitionReady {
                            transition_id: ev.transition_id,
                            protocol_version: ev.protocol_version,
                        }),
                    )
                    .await?;
                }
            }
            VoiceEvent::DaveExecuteTransition(ev) => {
                self.execute_transition(ev.transition_id);
            }
            VoiceEvent::DavePrepareEpoch(ev) if ev.epoch == 1 => {
                self.protocol_version = ev.protocol_version;
                if let Err(err) = self.reinit(ws).await {
                    self.state
                        .log_err(format!("[Voice] Warning during DAVE epoch reinit: {err}"));
                }
            }
            VoiceEvent::DaveMlsExternalSender(ev) => {
                if let Some(ref mut session) = self.session {
                    if let Err(e) = session.set_external_sender(&ev.external_sender) {
                        self.state
                            .log_err(format!("[Voice] Warning setting MLS external sender: {e:?}"));
                    }
                }
            }
            VoiceEvent::DaveMlsProposals(ev) => {
                let op = match ev.operation_type {
                    DaveMlsProposalsOperationType::Append => davey::ProposalsOperationType::APPEND,
                    DaveMlsProposalsOperationType::Revoke => davey::ProposalsOperationType::REVOKE,
                };
                let recognized: Vec<u64> = self.recognized_user_ids.iter().map(|u| u.0).collect();
                let commit_welcome = if let Some(ref mut session) = self.session {
                    match session.process_proposals(op, &ev.proposals, Some(&recognized)) {
                        Ok(res) => res,
                        Err(e) => {
                            self.state
                                .log_err(format!("[Voice] Warning processing MLS proposals: {e:?}"));
                            None
                        }
                    }
                } else {
                    None
                };

                if let Some(cw) = commit_welcome {
                    send_binary(
                        ws,
                        &VoiceEvent::from(DaveMlsCommitWelcome {
                            commit: cw.commit,
                            welcome: cw.welcome,
                        }),
                    )
                    .await?;
                }
            }
            VoiceEvent::DaveMlsAnnounceCommitTransition(ev) => {
                let res = self
                    .session
                    .as_mut()
                    .map(|s| s.process_commit(&ev.commit_message));
                match res {
                    Some(Ok(())) if ev.transition_id != 0 => {
                        self.pending_transitions
                            .insert(ev.transition_id, self.protocol_version);
                        send_json(
                            ws,
                            &VoiceEvent::from(DaveTransitionReady {
                                transition_id: ev.transition_id,
                                protocol_version: self.protocol_version,
                            }),
                        )
                        .await?;
                    }
                    Some(Err(e)) => {
                        self.state.log_err(format!(
                            "[Voice] MLS commit error: {e:?}; resetting DAVE session"
                        ));
                        send_json(
                            ws,
                            &VoiceEvent::from(DaveMlsInvalidCommitWelcome {
                                transition_id: ev.transition_id,
                            }),
                        )
                        .await?;
                        self.reinit(ws).await?;
                    }
                    _ => {}
                }
            }
            VoiceEvent::DaveMlsWelcome(ev) => {
                let res = self.session.as_mut().map(|s| s.process_welcome(&ev.welcome));
                match res {
                    Some(Ok(())) if ev.transition_id != 0 => {
                        self.pending_transitions
                            .insert(ev.transition_id, self.protocol_version);
                        send_json(
                            ws,
                            &VoiceEvent::from(DaveTransitionReady {
                                transition_id: ev.transition_id,
                                protocol_version: self.protocol_version,
                            }),
                        )
                        .await?;
                    }
                    Some(Err(e)) => {
                        self.state.log_err(format!(
                            "[Voice] MLS welcome error: {e:?}; resetting DAVE session"
                        ));
                        send_json(
                            ws,
                            &VoiceEvent::from(DaveMlsInvalidCommitWelcome {
                                transition_id: ev.transition_id,
                            }),
                        )
                        .await?;
                        self.reinit(ws).await?;
                    }
                    _ => {}
                }
            }
            _ => {}
        }

        Ok(())
    }
}

pub async fn run_voice_session(
    info: VoiceConnectionInfo,
    state: Arc<AppState>,
    mut cancel_rx: watch::Receiver<bool>,
) -> Result<(), String> {
    state.set_status(VoiceStatus::Connecting);

    let url = format!("wss://{}/?v={GATEWAY_VERSION}", info.endpoint);
    let ws_config = WebSocketConfig::default()
        .max_message_size(None)
        .max_frame_size(None);

    let (mut ws, _) = timeout(
        Duration::from_secs(15),
        tokio_tungstenite::connect_async_with_config(&url, Some(ws_config), true),
    )
    .await
    .map_err(|_| "Voice WebSocket connect timed out".to_string())?
    .map_err(|e| format!("Voice WebSocket connect error: {e}"))?;

    send_json(
        &mut ws,
        &VoiceEvent::from(Identify {
            server_id: VoiceGuildId(info.guild_id),
            session_id: info.session_id.clone(),
            token: info.token.clone(),
            user_id: VoiceUserId(info.user_id),
            max_dave_protocol_version: Some(davey::DAVE_PROTOCOL_VERSION),
        }),
    )
    .await?;

    let mut hello = None;
    let mut ready = None;
    let mut queued_events = Vec::new();

    let handshake_deadline = Instant::now() + Duration::from_secs(15);
    while hello.is_none() || ready.is_none() {
        let Some(event) = timeout(
            handshake_deadline.saturating_duration_since(Instant::now()),
            recv_event(&mut ws),
        )
        .await
        .map_err(|_| "Voice handshake timed out waiting for Hello/Ready".to_string())??
        else {
            continue;
        };

        match event {
            VoiceEvent::Hello(h) => hello = Some(h),
            VoiceEvent::Ready(r) => ready = Some(r),
            other => queued_events.push(other),
        }
    }

    let hello = hello.unwrap();
    let ready = ready.unwrap();

    let chosen_mode = PREFERRED_MODES
        .iter()
        .find(|&&m| ready.modes.iter().any(|avail| avail == m))
        .map(|s| (*s).to_string())
        .or_else(|| ready.modes.first().cloned())
        .ok_or_else(|| "Discord returned no supported voice encryption modes".to_string())?;

    let (udp_socket, external_ip, external_port) =
        udp_ip_discovery(ready.ip, ready.port, ready.ssrc).await?;

    send_json(
        &mut ws,
        &VoiceEvent::from(SelectProtocol {
            protocol: "udp".to_string(),
            data: ProtocolData {
                address: external_ip,
                port: external_port,
                mode: chosen_mode,
            },
        }),
    )
    .await?;

    let desc_deadline = Instant::now() + Duration::from_secs(15);
    let session_desc = loop {
        let Some(event) = timeout(
            desc_deadline.saturating_duration_since(Instant::now()),
            recv_event(&mut ws),
        )
        .await
        .map_err(|_| "Voice handshake timed out waiting for SessionDescription".to_string())??
        else {
            continue;
        };

        match event {
            VoiceEvent::SessionDescription(desc) => break desc,
            other => queued_events.push(other),
        }
    };

    let cipher = TransportCipher::from_mode(&session_desc.mode, &session_desc.secret_key)?;

    let dave_session = if let Some(version) = NonZeroU16::new(session_desc.dave_protocol_version) {
        let mut session = davey::DaveSession::new(version, info.user_id, info.channel_id, None)
            .map_err(|e| format!("DAVE init error: {e:?}"))?;
        let key_package = session
            .create_key_package()
            .map_err(|e| format!("DAVE key package error: {e:?}"))?;
        send_binary(
            &mut ws,
            &VoiceEvent::DaveMlsKeyPackage(DaveMlsKeyPackage { key_package }),
        )
        .await?;
        Some(session)
    } else {
        None
    };

    let mut dave = DaveState::new(
        info.user_id,
        info.channel_id,
        session_desc.dave_protocol_version,
        dave_session,
        Arc::clone(&state),
    );

    for ev in queued_events {
        dave.handle_event(&mut ws, ev).await?;
    }

    state.set_status(VoiceStatus::Connected {
        endpoint: info.endpoint.clone(),
        dave_version: session_desc.dave_protocol_version,
    });
    state.log(format!(
        "[Voice] Connected and staying always-on in channel {} (endpoint: {}, DAVE v{}).",
        info.channel_id, info.endpoint, session_desc.dave_protocol_version
    ));

    let heartbeat_interval = Duration::from_secs_f64((hello.heartbeat_interval / 1000.0).max(1.0));
    let mut next_heartbeat = Instant::now() + heartbeat_interval;
    let seed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(1);
    let mut seq_nonce: u64 = seed & ((1u64 << 53) - 1);

    let mut rtp_seq = Wrapping((seed & 0xFFFF) as u16);
    let mut rtp_ts = Wrapping((seed & 0xFFFF_FFFF) as u32);
    let mut crypto_nonce = Wrapping(((seed >> 8) & 0xFFFF_FFFF) as u32);
    let mut speaking = false;
    let mut silence_remaining: u8 = 0;

    let mut audio_tick = interval(Duration::from_millis(20));
    audio_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);

    loop {
        if *cancel_rx.borrow() {
            let _ = ws.close(None).await;
            return Ok(());
        }

        tokio::select! {
            biased;

            changed = cancel_rx.changed() => {
                if changed.is_err() || *cancel_rx.borrow() {
                    let _ = ws.close(None).await;
                    return Ok(());
                }
            }

            _ = sleep_until(next_heartbeat) => {
                seq_nonce = (seq_nonce + 1) & ((1u64 << 53) - 1);
                send_json(&mut ws, &VoiceEvent::from(Heartbeat { nonce: seq_nonce })).await?;
                next_heartbeat = Instant::now() + heartbeat_interval;
            }

            msg = recv_event(&mut ws) => {
                if let Some(event) = msg? {
                    dave.handle_event(&mut ws, event).await?;
                }
            }

            _ = audio_tick.tick() => {
                let maybe_frame = if state.is_music_paused() {
                    None
                } else {
                    state.opus_rx.lock().await.try_recv().ok()
                };

                if let Some(frame) = maybe_frame {
                    if !speaking {
                        let _ = send_json(
                            &mut ws,
                            &VoiceEvent::from(Speaking {
                                delay: Some(0),
                                speaking: SpeakingState::MICROPHONE,
                                ssrc: ready.ssrc,
                                user_id: None,
                            }),
                        )
                        .await;
                        speaking = true;
                    }
                    silence_remaining = 5;

                    let payload = dave.encrypt_opus(&frame.data);
                    if let Ok(pkt) = cipher.encrypt_rtp_packet(
                        ready.ssrc,
                        rtp_seq.0,
                        rtp_ts.0,
                        crypto_nonce.0,
                        &payload,
                    ) {
                        let _ = udp_socket.send(&pkt).await;
                    }
                    rtp_seq += Wrapping(1);
                    rtp_ts += Wrapping(frame.samples);
                    crypto_nonce += Wrapping(1);
                } else if speaking {
                    if silence_remaining > 0 {
                        silence_remaining -= 1;
                        let payload = dave.encrypt_opus(&SILENT_FRAME);
                        if let Ok(pkt) = cipher.encrypt_rtp_packet(
                            ready.ssrc,
                            rtp_seq.0,
                            rtp_ts.0,
                            crypto_nonce.0,
                            &payload,
                        ) {
                            let _ = udp_socket.send(&pkt).await;
                        }
                        rtp_seq += Wrapping(1);
                        rtp_ts += Wrapping(960);
                        crypto_nonce += Wrapping(1);
                    } else {
                        let _ = send_json(
                            &mut ws,
                            &VoiceEvent::from(Speaking {
                                delay: Some(0),
                                speaking: SpeakingState::empty(),
                                ssrc: ready.ssrc,
                                user_id: None,
                            }),
                        )
                        .await;
                        speaking = false;
                    }
                }
            }
        }
    }
}
