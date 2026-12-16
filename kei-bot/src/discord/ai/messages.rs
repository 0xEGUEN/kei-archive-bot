use std::sync::Arc;

use reqwest::Client;
use serde_json::{json, Value};

use super::{
    ai_allowed_mentions,
    panel::{build_ai_notice_card, build_ai_panel},
};
use crate::{
    ai::{self, AiReadyState},
    ai_actions::AiActionContext,
    ai_media::{self, AiMediaPayload},
    discord::rest::{send_channel_reply, user_can_control_message, user_can_manage_messages},
    state::AppState,
};

pub fn display_name_from_msg(msg: &Value) -> String {
    msg.pointer("/member/nick")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            msg.pointer("/author/global_name")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
        })
        .or_else(|| {
            msg.pointer("/author/username")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
        })
        .unwrap_or("User")
        .to_string()
}

pub fn ingest_message_users(state: &AppState, channel_id: u64, msg: &Value, bot_id: u64) {
    if channel_id == 0 {
        return;
    }
    if let Some(uid) = msg
        .pointer("/author/id")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok())
    {
        if uid != bot_id {
            if let Some(u) = msg.pointer("/author/username").and_then(Value::as_str) {
                state.remember_ai_user(channel_id, uid, u);
            }
            if let Some(g) = msg.pointer("/author/global_name").and_then(Value::as_str) {
                state.remember_ai_user(channel_id, uid, g);
            }
            if let Some(n) = msg.pointer("/member/nick").and_then(Value::as_str) {
                state.remember_ai_user(channel_id, uid, n);
            }
        }
    }
    if let Some(mentions) = msg.get("mentions").and_then(Value::as_array) {
        for u in mentions {
            let Some(uid) = u
                .get("id")
                .and_then(Value::as_str)
                .and_then(|s| s.parse::<u64>().ok())
            else {
                continue;
            };
            if uid == bot_id {
                continue;
            }
            if let Some(uname) = u.get("username").and_then(Value::as_str) {
                state.remember_ai_user(channel_id, uid, uname);
            }
            if let Some(gname) = u.get("global_name").and_then(Value::as_str) {
                state.remember_ai_user(channel_id, uid, gname);
            }
            if let Some(nick) = u.pointer("/member/nick").and_then(Value::as_str) {
                state.remember_ai_user(channel_id, uid, nick);
            }
        }
    }
}

fn append_reply_text_note(state: &AppState, msg: &Value, media: &mut AiMediaPayload) {
    if let Some(ref_msg) = msg.get("referenced_message").filter(|v| v.is_object()) {
        let ref_author = ref_msg
            .pointer("/author/global_name")
            .or_else(|| ref_msg.pointer("/author/username"))
            .and_then(Value::as_str)
            .unwrap_or("User");
        let ref_author_id = ref_msg
            .pointer("/author/id")
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<u64>().ok());
        let bot_id = state.bot_id.read().ok().and_then(|g| *g);
        let owner_hint = if bot_id.is_some() && ref_author_id == bot_id {
            "pesan milikmu sendiri (bot)"
        } else {
            "pesan milik user lain"
        };
        let ref_text = ref_msg
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if !ref_text.is_empty() {
            let short: String = ref_text.chars().take(240).collect();
            media.notes.push(format!(
                "User sedang me-reply {owner_hint} ({ref_author}): \"{short}\""
            ));
        } else {
            media.notes.push(format!(
                "User sedang me-reply {owner_hint} ({ref_author})."
            ));
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn send_ai_channel_chat(
    http: &Client,
    state: &Arc<AppState>,
    msg: &Value,
    channel_id: &str,
    channel_id_u64: u64,
    message_id: Option<&str>,
    author_id: Option<u64>,
    author_name: &str,
    prompt: &str,
    media: &AiMediaPayload,
) {
    let is_dm = msg.get("guild_id").is_none();
    let is_owner = state.is_bot_owner(author_id);
    let guild_id = if is_dm {
        if is_owner { state.guild_id() } else { None }
    } else {
        msg.get("guild_id")
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<u64>().ok())
            .or_else(|| state.guild_id())
    };
    let allow_actions = !is_dm || is_owner;
    let can_control_voice = if is_dm {
        is_owner
    } else {
        guild_id
            .map(|g| user_can_control_message(state, g, msg))
            .unwrap_or(false)
    };
    let can_manage_messages = if is_dm {
        false
    } else {
        guild_id
            .map(|g| user_can_manage_messages(state, g, msg))
            .unwrap_or(false)
    };
    let trigger_message_id = msg
        .get("id")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok());
    let reply_target_message_id = msg
        .pointer("/referenced_message/id")
        .or_else(|| msg.pointer("/message_reference/message_id"))
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok());
    let reply_target_author_id = msg
        .pointer("/referenced_message/author/id")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok());
    let action_ctx = AiActionContext {
        guild_id,
        channel_id: channel_id_u64,
        trigger_message_id,
        reply_target_message_id,
        reply_target_author_id,
        user_id: author_id,
        username: author_name.to_string(),
        can_control_voice,
        can_manage_messages,
        allow_actions,
    };
    match ai::chat(http, state, channel_id_u64, &action_ctx, prompt, media, true).await {
        Ok(reply) => {
            let chunks = if reply.text.trim().is_empty() && !reply.media_cards.is_empty() {
                Vec::new()
            } else {
                ai::split_discord_chunks(&reply.text, 1950)
            };
            let mut card_iter = reply.media_cards.into_iter();
            if chunks.is_empty() {
                for (idx, card) in card_iter.enumerate() {
                    send_channel_reply(
                        http,
                        state,
                        channel_id,
                        if idx == 0 { message_id } else { None },
                        card,
                    )
                    .await;
                }
                return;
            }
            for (idx, chunk) in chunks.iter().enumerate() {
                let is_reply = idx == 0 && message_id.is_some();
                let mut payload = json!({
                    "content": chunk,
                    "allowed_mentions": ai_allowed_mentions(is_reply)
                });
                if idx + 1 == chunks.len() {
                    if let Some(card) = card_iter.next() {
                        if let Some(embeds) = card.get("embeds") {
                            payload["embeds"] = embeds.clone();
                        }
                        if let Some(comps) = card.get("components") {
                            payload["components"] = comps.clone();
                        }
                    }
                }
                send_channel_reply(
                    http,
                    state,
                    channel_id,
                    if idx == 0 { message_id } else { None },
                    payload,
                )
                .await;
            }
            for card in card_iter {
                send_channel_reply(http, state, channel_id, None, card).await;
            }
        }
        Err(err) => {
            let safe_err: String = err.chars().take(1900).collect();
            send_channel_reply(
                http,
                state,
                channel_id,
                message_id,
                json!({ "content": safe_err }),
            )
            .await;
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn handle_ai_dm_message(
    http: &Client,
    state: &Arc<AppState>,
    msg: &Value,
    channel_id: &str,
    channel_id_u64: u64,
    author_id: Option<u64>,
    author_name: &str,
    cleaned: &str,
) {
    if !ai::is_ready(state) {
        send_channel_reply(http, state, channel_id, None, build_ai_notice_card(state)).await;
        return;
    }
    if let Err(wait_secs) = ai::check_cooldown(state, author_id) {
        send_channel_reply(
            http,
            state,
            channel_id,
            None,
            json!({ "content": format!("⏳ Tunggu **{wait_secs} detik** lagi sebelum kirim pesan AI berikutnya.") }),
        )
        .await;
        return;
    }
    ai::send_typing(http, state, channel_id).await;
    let mut media = if ai_media::has_discord_media(msg) {
        ai_media::extract_from_message(http, state, msg).await
    } else {
        AiMediaPayload::default()
    };
    append_reply_text_note(state, msg, &mut media);
    send_ai_channel_chat(
        http,
        state,
        msg,
        channel_id,
        channel_id_u64,
        None,
        author_id,
        author_name,
        cleaned,
        &media,
    )
    .await;
}

#[allow(clippy::too_many_arguments)]
pub async fn handle_ai_non_mention(
    http: &Client,
    state: &Arc<AppState>,
    msg: &Value,
    channel_id: &str,
    channel_id_u64: u64,
    content: &str,
    bot_id_str: &str,
) {
    let is_dedicated_ai_channel = state.ai_channel_id() == Some(channel_id_u64);
    let is_reply_to_bot = msg
        .pointer("/referenced_message/author/id")
        .and_then(Value::as_str)
        == Some(bot_id_str);

    if !(is_dedicated_ai_channel || is_reply_to_bot) || !ai::is_ready(state) {
        return;
    }

    let trimmed = content.trim();
    let has_media = ai_media::has_discord_media(msg);
    if trimmed.starts_with("//") || (trimmed.is_empty() && !has_media) {
        return;
    }
    let message_id = msg.get("id").and_then(Value::as_str);
    let author_id = msg
        .pointer("/author/id")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok());
    let author_name = display_name_from_msg(msg);
    if let Err(wait_secs) = ai::check_cooldown(state, author_id) {
        send_channel_reply(
            http,
            state,
            channel_id,
            message_id,
            json!({ "content": format!("⏳ Tunggu **{wait_secs} detik** lagi sebelum kirim pesan AI berikutnya.") }),
        )
        .await;
        return;
    }
    if ai::is_ready(state) {
        ai::send_typing(http, state, channel_id).await;
    }
    let mut media = if has_media {
        ai_media::extract_from_message(http, state, msg).await
    } else {
        AiMediaPayload::default()
    };
    append_reply_text_note(state, msg, &mut media);

    send_ai_channel_chat(
        http,
        state,
        msg,
        channel_id,
        channel_id_u64,
        message_id,
        author_id,
        &author_name,
        trimmed,
        &media,
    )
    .await;
}

#[allow(clippy::too_many_arguments)]
pub async fn handle_ai_mention(
    http: &Client,
    state: &Arc<AppState>,
    msg: &Value,
    channel_id: &str,
    channel_id_u64: u64,
    message_id: Option<&str>,
    author_id: Option<u64>,
    author_name: &str,
    cleaned: &str,
    cleaned_lower: &str,
) -> bool {
    if matches!(
        cleaned_lower,
        "ai" | "aimenu" | "ai-menu" | "chat" | "token" | "tokens" | "usage" | "ai-usage" | "quota"
    ) {
        send_channel_reply(
            http,
            state,
            channel_id,
            message_id,
            build_ai_panel(state, channel_id_u64, None),
        )
        .await;
        return true;
    }

    if matches!(cleaned_lower, "ai-reset" | "resetai" | "clearai") {
        if matches!(ai::ready_state(state), AiReadyState::NoApiKey) {
            send_channel_reply(
                http,
                state,
                channel_id,
                message_id,
                json!({ "content": ai::AI_DEV_NOTICE }),
            )
            .await;
            return true;
        }
        let cleared = state.clear_ai_memory_channel(channel_id_u64);
        let msg_txt = if cleared > 0 {
            format!("🧹 Memori percakapan AI di channel ini dibersihkan (**{cleared} pesan** dihapus).")
        } else {
            "⚪ Memori percakapan AI di channel ini sudah kosong.".to_string()
        };
        send_channel_reply(
            http,
            state,
            channel_id,
            message_id,
            json!({ "content": msg_txt }),
        )
        .await;
        return true;
    }

    if let Some(rest) = cleaned
        .strip_prefix("ask ")
        .or_else(|| cleaned.strip_prefix("Ask "))
        .or_else(|| cleaned.strip_prefix("ASK "))
        .or_else(|| cleaned.strip_prefix("ai "))
        .or_else(|| cleaned.strip_prefix("AI "))
    {
        let prompt = rest.trim();
        if ai::is_ready(state) {
            if let Err(wait_secs) = ai::check_cooldown(state, author_id) {
                send_channel_reply(
                    http,
                    state,
                    channel_id,
                    message_id,
                    json!({ "content": format!("⏳ Tunggu **{wait_secs} detik** lagi sebelum kirim pesan AI berikutnya.") }),
                )
                .await;
                return true;
            }
            ai::send_typing(http, state, channel_id).await;
        }
        let mut media = if ai::is_ready(state) && ai_media::has_discord_media(msg) {
            ai_media::extract_from_message(http, state, msg).await
        } else {
            AiMediaPayload::default()
        };
        append_reply_text_note(state, msg, &mut media);
        send_ai_channel_chat(
            http,
            state,
            msg,
            channel_id,
            channel_id_u64,
            message_id,
            author_id,
            author_name,
            prompt,
            &media,
        )
        .await;
        return true;
    }

    false
}

#[allow(clippy::too_many_arguments)]
pub async fn handle_ai_freeform_mention(
    http: &Client,
    state: &Arc<AppState>,
    msg: &Value,
    channel_id: &str,
    channel_id_u64: u64,
    message_id: Option<&str>,
    author_id: Option<u64>,
    author_name: &str,
    cleaned: &str,
) {
    match ai::ready_state(state) {
        AiReadyState::Ready => {
            if let Err(wait_secs) = ai::check_cooldown(state, author_id) {
                send_channel_reply(
                    http,
                    state,
                    channel_id,
                    message_id,
                    json!({ "content": format!("⏳ Tunggu **{wait_secs} detik** lagi sebelum kirim pesan AI berikutnya.") }),
                )
                .await;
                return;
            }
            ai::send_typing(http, state, channel_id).await;
            let mut media = if ai_media::has_discord_media(msg) {
                ai_media::extract_from_message(http, state, msg).await
            } else {
                AiMediaPayload::default()
            };
            append_reply_text_note(state, msg, &mut media);
            send_ai_channel_chat(
                http,
                state,
                msg,
                channel_id,
                channel_id_u64,
                message_id,
                author_id,
                author_name,
                cleaned,
                &media,
            )
            .await;
        }
        AiReadyState::NoApiKey | AiReadyState::Disabled => {
            send_channel_reply(
                http,
                state,
                channel_id,
                message_id,
                build_ai_notice_card(state),
            )
            .await;
        }
    }
}
