use std::sync::Arc;

use reqwest::Client;
use serde_json::{json, Value};

use super::{
    ai_allowed_mentions,
    panel::{build_ai_ask_modal, build_ai_panel, build_ai_voice_panel},
};
use crate::{
    ai::{self, AiReadyState},
    ai_actions::AiActionContext,
    ai_media,
    discord::rest::{
        edit_original_interaction, send_channel_reply, send_interaction_callback,
        send_interaction_followup, user_can_control_interaction,
        user_can_manage_messages_interaction, user_is_owner_or_admin,
    },
    state::AppState,
};

#[allow(clippy::too_many_arguments)]
async fn run_deferred_ai_reply(
    http: &Client,
    state: &Arc<AppState>,
    interaction: &Value,
    id: &str,
    token: &str,
    user_id: Option<u64>,
    username: &str,
    prompt: &str,
) {
    match ai::ready_state(state) {
        AiReadyState::NoApiKey => {
            let _ = send_interaction_callback(
                http,
                id,
                token,
                json!({
                    "type": 4,
                    "data": { "content": ai::AI_DEV_NOTICE, "flags": 64 }
                }),
            )
            .await;
            return;
        }
        AiReadyState::Disabled => {
            let _ = send_interaction_callback(
                http,
                id,
                token,
                json!({
                    "type": 4,
                    "data": { "content": ai::AI_DISABLED_NOTICE, "flags": 64 }
                }),
            )
            .await;
            return;
        }
        AiReadyState::Ready => {}
    }

    let _ = send_interaction_callback(http, id, token, json!({ "type": 5 })).await;
    let app_id = state.application_id.read().ok().and_then(|g| *g).unwrap_or(0);
    let channel_str = interaction
        .get("channel_id")
        .and_then(Value::as_str)
        .unwrap_or("0");
    let ch_u64 = channel_str.parse::<u64>().unwrap_or(0);
    let display_name = interaction
        .pointer("/member/nick")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            interaction
                .pointer("/member/user/global_name")
                .or_else(|| interaction.pointer("/user/global_name"))
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
        })
        .unwrap_or(username);
    if let Some(uid) = user_id {
        state.remember_ai_user(ch_u64, uid, username);
        state.remember_ai_user(ch_u64, uid, display_name);
    }

    let media = ai_media::extract_from_interaction(http, interaction).await;
    let is_dm = interaction.get("guild_id").is_none();
    let is_owner = state.is_bot_owner(user_id);
    let guild_id = if is_dm {
        if is_owner { state.guild_id() } else { None }
    } else {
        interaction
            .get("guild_id")
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<u64>().ok())
            .or_else(|| state.guild_id())
    };
    if let Some(gid) = guild_id {
        if let Some(uid) = user_id {
            let nick = interaction.pointer("/member/nick").and_then(Value::as_str);
            let gname = interaction
                .pointer("/member/user/global_name")
                .or_else(|| interaction.pointer("/user/global_name"))
                .and_then(Value::as_str);
            state.remember_guild_member_names(gid, uid, &[Some(username), gname, nick]);
        }
    }
    let allow_actions = !is_dm || is_owner;
    let can_control_voice = if is_dm {
        is_owner
    } else {
        user_can_control_interaction(state, interaction)
    };
    let can_manage_messages = if is_dm {
        false
    } else {
        user_can_manage_messages_interaction(state, guild_id, interaction)
    };
    let action_ctx = AiActionContext {
        guild_id,
        channel_id: ch_u64,
        trigger_message_id: None,
        reply_target_message_id: None,
        reply_target_author_id: None,
        user_id,
        username: display_name.to_string(),
        can_control_voice,
        can_manage_messages,
        allow_actions,
        is_bot_owner: is_owner,
    };
    match ai::chat(http, state, ch_u64, &action_ctx, prompt, &media, false).await {
        Ok(reply) => {
            let chunks = if reply.text.trim().is_empty() && !reply.media_cards.is_empty() {
                Vec::new()
            } else {
                ai::split_discord_chunks(&reply.text, 1950)
            };
            let mut card_iter = reply.media_cards.into_iter();
            if let Some(first) = chunks.first() {
                let mut payload = json!({
                    "content": first,
                    "allowed_mentions": ai_allowed_mentions(false)
                });
                if chunks.len() == 1 {
                    if let Some(card) = card_iter.next() {
                        if let Some(embeds) = card.get("embeds") {
                            payload["embeds"] = embeds.clone();
                        }
                        if let Some(comps) = card.get("components") {
                            payload["components"] = comps.clone();
                        }
                    }
                }
                if send_interaction_followup(http, app_id, token, payload.clone())
                    .await
                    .is_none()
                {
                    let _ = edit_original_interaction(http, app_id, token, payload).await;
                }
            } else if let Some(card) = card_iter.next() {
                if send_interaction_followup(http, app_id, token, card.clone())
                    .await
                    .is_none()
                {
                    let _ = edit_original_interaction(http, app_id, token, card).await;
                }
            }
            for extra in chunks.iter().skip(1) {
                send_channel_reply(
                    http,
                    state,
                    channel_str,
                    None,
                    json!({
                        "content": extra,
                        "allowed_mentions": ai_allowed_mentions(false)
                    }),
                )
                .await;
            }
            for card in card_iter {
                send_channel_reply(http, state, channel_str, None, card).await;
            }
        }
        Err(err) => {
            let safe_err: String = err.chars().take(1900).collect();
            let _ = edit_original_interaction(
                http,
                app_id,
                token,
                json!({ "content": safe_err }),
            )
            .await;
        }
    }
}

pub async fn handle_ai_menu_slash(
    http: &Client,
    state: &Arc<AppState>,
    interaction: &Value,
    id: &str,
    token: &str,
) {
    let ch_u64 = interaction
        .get("channel_id")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    let payload = json!({
        "type": 4,
        "data": build_ai_panel(state, ch_u64, None)
    });
    if let Err(err) = send_interaction_callback(http, id, token, payload).await {
        state.log_err(format!("[Discord UI] {err}"));
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn handle_ai_voice_slash(
    http: &Client,
    state: &Arc<AppState>,
    id: &str,
    token: &str,
) {
    let payload = json!({
        "type": 4,
        "data": build_ai_voice_panel(state, None)
    });
    if let Err(err) = send_interaction_callback(http, id, token, payload).await {
        state.log_err(format!("[Discord UI] {err}"));
    }
}

pub async fn handle_ai_ask_slash(
    http: &Client,
    state: &Arc<AppState>,
    interaction: &Value,
    id: &str,
    token: &str,
    user_id: Option<u64>,
    username: &str,
) {
    let prompt = interaction
        .pointer("/data/options")
        .and_then(Value::as_array)
        .and_then(|opts| {
            opts.iter()
                .find(|o| o.get("name").and_then(Value::as_str) == Some("prompt"))
                .and_then(|o| o.get("value").and_then(Value::as_str))
        })
        .unwrap_or("")
        .trim()
        .to_string();
    run_deferred_ai_reply(http, state, interaction, id, token, user_id, username, &prompt).await;
}

pub async fn handle_ai_reset_slash(
    http: &Client,
    state: &Arc<AppState>,
    interaction: &Value,
    id: &str,
    token: &str,
) {
    if matches!(ai::ready_state(state), AiReadyState::NoApiKey) {
        let _ = send_interaction_callback(
            http,
            id,
            token,
            json!({
                "type": 4,
                "data": { "content": ai::AI_DEV_NOTICE, "flags": 64 }
            }),
        )
        .await;
        return;
    }
    let ch_u64 = interaction
        .get("channel_id")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    let cleared = state.clear_ai_memory_channel(ch_u64);
    let msg = if cleared > 0 {
        format!("🧹 Memori percakapan AI di channel ini dibersihkan (**{cleared} pesan** dihapus).")
    } else {
        "⚪ Memori percakapan AI di channel ini memang sudah kosong.".to_string()
    };
    let _ = send_interaction_callback(
        http,
        id,
        token,
        json!({ "type": 4, "data": { "content": msg } }),
    )
    .await;
}

#[allow(clippy::too_many_arguments)]
pub async fn handle_ai_component(
    http: &Client,
    state: &Arc<AppState>,
    interaction: &Value,
    id: &str,
    token: &str,
    username: &str,
    custom_id: &str,
) {
    let ch_u64 = interaction
        .get("channel_id")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);

    match custom_id {
        "ai:ask_modal" => {
            if !ai::is_ready(state) {
                let notice = match ai::ready_state(state) {
                    AiReadyState::NoApiKey => ai::AI_DEV_NOTICE,
                    AiReadyState::Disabled => ai::AI_DISABLED_NOTICE,
                    AiReadyState::Ready => "",
                };
                let _ = send_interaction_callback(
                    http,
                    id,
                    token,
                    json!({ "type": 4, "data": { "content": notice, "flags": 64 } }),
                )
                .await;
                return;
            }
            let _ = send_interaction_callback(
                http,
                id,
                token,
                json!({ "type": 9, "data": build_ai_ask_modal() }),
            )
            .await;
        }
        "ai:clear_channel" => {
            let cleared = state.clear_ai_memory_channel(ch_u64);
            let notice = if cleared > 0 {
                format!("Memori AI channel ini dibersihkan ({cleared} pesan dihapus) oleh {username}.")
            } else {
                "Memori AI channel ini memang sudah kosong.".to_string()
            };
            let _ = send_interaction_callback(
                http,
                id,
                token,
                json!({ "type": 7, "data": build_ai_panel(state, ch_u64, Some(&notice)) }),
            )
            .await;
        }
        "ai:toggle" => {
            if !user_is_owner_or_admin(state, interaction) {
                let _ = send_interaction_callback(
                    http,
                    id,
                    token,
                    json!({
                        "type": 4,
                        "data": {
                            "content": "🔒 Hanya Owner Bot / Server Administrator yang boleh menyalakan atau mematikan AI Chat.",
                            "flags": 64
                        }
                    }),
                )
                .await;
                return;
            }
            if state.config.ai.api_key.is_none() {
                let _ = send_interaction_callback(
                    http,
                    id,
                    token,
                    json!({ "type": 4, "data": { "content": ai::AI_DEV_NOTICE, "flags": 64 } }),
                )
                .await;
                return;
            }
            let next = state.set_ai_enabled(!state.is_ai_enabled());
            state.log(format!(
                "[Discord:{username}] AI Chat: {}",
                if next { "ON" } else { "OFF" }
            ));
            let notice = format!(
                "AI Chat sekarang: {}.",
                if next { "Aktif" } else { "Dimatikan" }
            );
            let _ = send_interaction_callback(
                http,
                id,
                token,
                json!({ "type": 7, "data": build_ai_panel(state, ch_u64, Some(&notice)) }),
            )
            .await;
        }
        "ai:check_quota" => {
            let _ = send_interaction_callback(http, id, token, json!({ "type": 6 })).await;
            let app_id = state.application_id.read().ok().and_then(|g| *g).unwrap_or(0);
            let notice = match ai::fetch_provider_quota(http, state).await {
                Ok(msg) | Err(msg) => msg,
            };
            let _ = edit_original_interaction(
                http,
                app_id,
                token,
                build_ai_panel(state, ch_u64, Some(&notice)),
            )
            .await;
        }
        "ai:reset_usage" => {
            if !user_is_owner_or_admin(state, interaction) {
                let _ = send_interaction_callback(
                    http,
                    id,
                    token,
                    json!({
                        "type": 4,
                        "data": {
                            "content": "🔒 Hanya Owner Bot / Server Administrator yang boleh mereset counter token usage.",
                            "flags": 64
                        }
                    }),
                )
                .await;
                return;
            }
            let prev = state.reset_ai_usage_counters();
            state.log(format!(
                "[Discord:{username}] Reset AI token usage counter (was {prev} tokens)."
            ));
            let notice = format!(
                "Counter token usage direset ke 0 (sebelumnya {} token).",
                ai::format_token_count(prev)
            );
            let _ = send_interaction_callback(
                http,
                id,
                token,
                json!({ "type": 7, "data": build_ai_panel(state, ch_u64, Some(&notice)) }),
            )
            .await;
        }
        "ai:dm_toggle" => {
            if !user_is_owner_or_admin(state, interaction) {
                let _ = send_interaction_callback(
                    http,
                    id,
                    token,
                    json!({
                        "type": 4,
                        "data": {
                            "content": "🔒 Hanya Owner Bot / Server Administrator yang boleh menyalakan atau mematikan Mode DM.",
                            "flags": 64
                        }
                    }),
                )
                .await;
                return;
            }
            let next = state.toggle_dm_enabled();
            state.log(format!(
                "[Discord:{username}] DM Mode: {}",
                if next { "ON" } else { "OFF" }
            ));
            let notice = format!(
                "Mode Direct Message (DM) sekarang: {}.",
                if next { "ON (Aktif)" } else { "OFF (Dimatikan)" }
            );
            let _ = send_interaction_callback(
                http,
                id,
                token,
                json!({ "type": 7, "data": build_ai_panel(state, ch_u64, Some(&notice)) }),
            )
            .await;
        }
        "ai:voice_panel" => {
            let _ = send_interaction_callback(
                http,
                id,
                token,
                json!({ "type": 7, "data": build_ai_voice_panel(state, None) }),
            )
            .await;
        }
        "ai:voice_toggle" => {
            if !user_is_owner_or_admin(state, interaction) {
                let _ = send_interaction_callback(
                    http,
                    id,
                    token,
                    json!({
                        "type": 4,
                        "data": {
                            "content": "🔒 Hanya Owner Bot / Server Administrator yang boleh mengubah pengaturan Voice AI.",
                            "flags": 64
                        }
                    }),
                )
                .await;
                return;
            }
            let next = state.toggle_ai_voice_enabled();
            state.log(format!(
                "[Discord:{username}] AI Voice (Dev): {}",
                if next { "ON" } else { "OFF" }
            ));
            let notice = format!(
                "✅ Voice AI diset **{}** *(🚧 fitur suara VC masih dalam pengembangan)*.",
                if next { "ON" } else { "OFF" }
            );
            let _ = send_interaction_callback(
                http,
                id,
                token,
                json!({ "type": 7, "data": build_ai_voice_panel(state, Some(&notice)) }),
            )
            .await;
        }
        "ai:voice_status" => {
            let _ = send_interaction_callback(
                http,
                id,
                token,
                json!({
                    "type": 4,
                    "data": {
                        "content": ai::AI_VOICE_DEV_NOTICE,
                        "flags": 64
                    }
                }),
            )
            .await;
        }
        "ai:refresh" => {
            let _ = send_interaction_callback(
                http,
                id,
                token,
                json!({ "type": 7, "data": build_ai_panel(state, ch_u64, None) }),
            )
            .await;
        }
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn handle_ai_modal(
    http: &Client,
    state: &Arc<AppState>,
    interaction: &Value,
    id: &str,
    token: &str,
    user_id: Option<u64>,
    username: &str,
    prompt: &str,
) {
    run_deferred_ai_reply(
        http,
        state,
        interaction,
        id,
        token,
        user_id,
        username,
        prompt.trim(),
    )
    .await;
}
