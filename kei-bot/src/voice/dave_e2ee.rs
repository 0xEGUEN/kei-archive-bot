use std::{
    collections::{HashMap, HashSet},
    num::NonZeroU16,
    sync::Arc,
};

use serenity_voice_model::{
    id::UserId as VoiceUserId,
    payload::{
        DaveMlsCommitWelcome, DaveMlsInvalidCommitWelcome, DaveMlsKeyPackage,
        DaveMlsProposalsOperationType, DaveTransitionReady,
    },
    Event as VoiceEvent,
};

use crate::{
    state::AppState,
    voice::connection::{send_binary, send_json, WsStream},
};

pub struct DaveState {
    user_id: u64,
    channel_id: u64,
    session: Option<davey::DaveSession>,
    protocol_version: u16,
    target_version: u16,
    external_sender: Option<Vec<u8>>,
    pending_transitions: HashMap<u16, u16>,
    recognized_user_ids: HashSet<VoiceUserId>,
    state: Arc<AppState>,
}

impl DaveState {
    pub fn new(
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
            target_version: protocol_version,
            external_sender: None,
            pending_transitions: HashMap::new(),
            recognized_user_ids,
            state,
        }
    }

    pub fn encrypt_opus(&mut self, frame: &[u8]) -> Vec<u8> {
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

    async fn reinit(&mut self, ws: &mut WsStream, version_raw: u16) -> Result<(), String> {
        if let Some(version) = NonZeroU16::new(version_raw) {
            let key_package = if let Some(ref mut session) = self.session {
                session
                    .reinit(version, self.user_id, self.channel_id, None)
                    .map_err(|e| format!("DAVE reinit error: {e:?}"))?;
                if let Some(ref sender) = self.external_sender {
                    let _ = session.set_external_sender(sender);
                }
                session
                    .create_key_package()
                    .map_err(|e| format!("DAVE key package error: {e:?}"))?
            } else {
                let mut session =
                    davey::DaveSession::new(version, self.user_id, self.channel_id, None)
                        .map_err(|e| format!("DAVE init error: {e:?}"))?;
                if let Some(ref sender) = self.external_sender {
                    let _ = session.set_external_sender(sender);
                }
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
        self.target_version = new_version;

        if new_version == 0 {
            if let Some(ref mut session) = self.session {
                let _ = session.reset();
                session.set_passthrough_mode(true, Some(10));
            }
        } else if transition_id > 0 && old_version == 0 && new_version != 0 {
            if let Some(ref mut session) = self.session {
                session.set_passthrough_mode(true, Some(10));
            }
        }
    }

    pub async fn handle_event(&mut self, ws: &mut WsStream, event: VoiceEvent) -> Result<(), String> {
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
                self.target_version = ev.protocol_version;
                if let Err(err) = self.reinit(ws, ev.protocol_version).await {
                    self.state
                        .log_err(format!("[Voice] Warning during DAVE epoch reinit: {err}"));
                }
            }
            VoiceEvent::DaveMlsExternalSender(ev) => {
                self.external_sender = Some(ev.external_sender.clone());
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
                        let ver = self.target_version;
                        self.pending_transitions.insert(ev.transition_id, ver);
                        send_json(
                            ws,
                            &VoiceEvent::from(DaveTransitionReady {
                                transition_id: ev.transition_id,
                                protocol_version: ver,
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
                        self.reinit(ws, self.target_version).await?;
                    }
                    _ => {}
                }
            }
            VoiceEvent::DaveMlsWelcome(ev) => {
                let res = self.session.as_mut().map(|s| s.process_welcome(&ev.welcome));
                match res {
                    Some(Ok(())) if ev.transition_id != 0 => {
                        let ver = self.target_version;
                        self.pending_transitions.insert(ev.transition_id, ver);
                        send_json(
                            ws,
                            &VoiceEvent::from(DaveTransitionReady {
                                transition_id: ev.transition_id,
                                protocol_version: ver,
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
                        self.reinit(ws, self.target_version).await?;
                    }
                    _ => {}
                }
            }
            _ => {}
        }

        Ok(())
    }
}
