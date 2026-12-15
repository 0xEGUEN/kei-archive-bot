use std::sync::Arc;

use reqwest::Client;
use serde_json::{json, Value};

use crate::{
    ai::{self, AiReadyState},
    ai_actions::AiActionContext,
    ai_media::{self, AiMediaPayload},
    discord::rest::{
        edit_original_interaction, send_channel_reply, send_interaction_callback,
        send_interaction_followup, user_can_control_interaction, user_can_control_message,
        user_is_owner_or_admin,
    },
    state::AppState,
};

pub fn build_ai_panel(state: &AppState, channel_id: u64, notice: Option<&str>) -> Value {
    let (status_kind, status_label) = ai::status_summary(state);
    let (total_channels, total_msgs) = state.ai_memory_counts();
    let ch_msgs = state.ai_channel_memory_count(channel_id);
    let has_key = state.config.ai.api_key.is_some();
    let ai_enabled = state.is_ai_enabled();
    let dm_enabled = state.is_dm_enabled();
    let dedicated_ch = state
        .ai_channel_id()
        .map(|id| format!("<#{id}>"))
        .unwrap_or_else(|| "*Belum diatur (pakai `/ask` / `@Bot`)*".to_string());
    let dm_label = if dm_enabled {
        "🟢 **ON** *(Balas DM otomatis)*"
    } else {
        "⏸️ **OFF** *(DM diabaikan)*"
    };
    let bot_name = state
        .bot_username
        .read()
        .map(|s| s.clone())
        .unwrap_or_else(|_| "Bot".to_string());

    let base_desc = match status_kind {
        "ready" => format!(
            "Ngobrol langsung dengan AI yang sadar konteks musik & memori channel.\n• Ketik **`/ask <pertanyaan>`**, tag **`@{bot_name} <pesan>`**, atau **reply** balasan bot.\n• Klik **`💬 Tanya AI`** di bawah untuk kirim prompt lewat form."
        ),
        "disabled" => ai::AI_DISABLED_NOTICE.to_string(),
        _ => ai::AI_DEV_NOTICE.to_string(),
    };

    let (description, color) = match notice {
        Some(msg) => (format!("✅ **{msg}**\n\n{base_desc}"), 0x2ECC71u32),
        None => {
            let c = match status_kind {
                "ready" => 0x5865F2u32,
                "disabled" => 0x95A5A6u32,
                _ => 0xF1C40Fu32,
            };
            (base_desc, c)
        }
    };

    let toggle_label = if ai_enabled {
        "⏸️ Matikan AI"
    } else {
        "▶️ Aktifkan AI"
    };

    let usage = state.ai_usage_snapshot();
    let mut usage_lines = vec![format!(
        "Terpakai: **`{}`** token *(In: `{}` • Out: `{}` • `{}` req)*",
        ai::format_token_count(usage.total_tokens),
        ai::format_token_count(usage.prompt_tokens),
        ai::format_token_count(usage.completion_tokens),
        ai::format_token_count(usage.request_count),
    )];
    if usage.last_total_tokens > 0 {
        let est = if usage.last_estimated { " ~est" } else { "" };
        usage_lines.push(format!(
            "Terakhir: `{}` token{est} *(In `{}` / Out `{}`)*",
            ai::format_token_count(usage.last_total_tokens),
            ai::format_token_count(usage.last_prompt_tokens),
            ai::format_token_count(usage.last_completion_tokens),
        ));
    }
    if let Some(ref credits) = usage.provider_credits_label {
        usage_lines.push(format!("Kuota Live API: **{credits}**"));
    } else if let Some(rem) = usage.provider_remaining_tokens {
        let mut live = match usage.provider_limit_tokens {
            Some(lim) => format!(
                "Sisa Live API: **`{}` / `{}`** token",
                ai::format_token_count(rem),
                ai::format_token_count(lim)
            ),
            None => format!("Sisa Live API: **`{}`** token", ai::format_token_count(rem)),
        };
        if let Some(ref rst) = usage.provider_reset_tokens {
            live.push_str(&format!(" *(reset `{rst}`)*"));
        }
        usage_lines.push(live);
    }
    if let Some(limit) = usage.token_limit {
        let remaining = limit.saturating_sub(usage.total_tokens);
        usage_lines.push(format!(
            "Sisa Kuota Paket: **`{}` / `{}`** token",
            ai::format_token_count(remaining),
            ai::format_token_count(limit)
        ));
        usage_lines.push(ai::build_usage_bar(usage.total_tokens, limit));
    } else if usage.provider_remaining_tokens.is_none() && usage.provider_credits_label.is_none() {
        usage_lines.push(
            "*Tips: set `AI_TOKEN_LIMIT` di `.env` atau Web Dashboard untuk hitung sisa token paket.*"
                .to_string(),
        );
    }

    json!({
        "embeds": [{
            "title": "🤖 Menu AI Chat (Music-Aware)",
            "color": color,
            "description": description,
            "fields": [
                {
                    "name": "📡 Status & Model",
                    "value": format!(
                        "{status_label}\nProvider: `{}` • Model: `{}`",
                        state.config.ai.provider_name,
                        state.ai_model()
                    ),
                    "inline": false
                },
                {
                    "name": "📊 Token Usage & Sisa Kuota",
                    "value": usage_lines.join("\n"),
                    "inline": false
                },
                {
                    "name": "🧠 Memori Percakapan",
                    "value": format!(
                        "Channel ini: `{ch_msgs}` pesan\nTotal aktif: `{total_msgs}` pesan (`{total_channels}` channel)"
                    ),
                    "inline": true
                },
                {
                    "name": "💬 Channel AI & Mode DM",
                    "value": format!("{dedicated_ch}\nDM Bot: {dm_label}"),
                    "inline": true
                }
            ],
            "footer": { "text": "Gunakan /ai, /ask, /ai-reset, @Bot token • Konfigurasi lengkap di Web Dashboard" }
        }],
        "components": [
            {
                "type": 1,
                "components": [
                    {
                        "type": 2,
                        "style": 1,
                        "label": "💬 Tanya AI",
                        "custom_id": "ai:ask_modal",
                        "disabled": !ai::is_ready(state)
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": "🧹 Reset Memori",
                        "custom_id": "ai:clear_channel",
                        "disabled": !has_key
                    },
                    {
                        "type": 2,
                        "style": if ai_enabled { 4 } else { 3 },
                        "label": toggle_label,
                        "custom_id": "ai:toggle",
                        "disabled": !has_key
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": "🔃 Refresh",
                        "custom_id": "ai:refresh"
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": "📖 Menu",
                        "custom_id": "menu:page:0"
                    }
                ]
            },
            {
                "type": 1,
                "components": [
                    {
                        "type": 2,
                        "style": 2,
                        "label": "📊 Cek Kuota API",
                        "custom_id": "ai:check_quota",
                        "disabled": !has_key
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": "♻️ Reset Counter Token",
                        "custom_id": "ai:reset_usage",
                        "disabled": !has_key
                    },
                    {
                        "type": 2,
                        "style": if dm_enabled { 3 } else { 2 },
                        "label": if dm_enabled { "💬 DM: ON" } else { "💬 DM: OFF" },
                        "custom_id": "ai:dm_toggle"
                    }
                ]
            }
        ]
    })
}

pub fn build_ai_ask_modal() -> Value {
    json!({
        "custom_id": "ai:ask_submit",
        "title": "🤖 Tanya AI Chat Kei",
        "components": [
            {
                "type": 1,
                "components": [{
                    "type": 4,
                    "custom_id": "prompt",
                    "label": "Pertanyaan atau obrolan untuk Kei AI",
                    "style": 2,
                    "min_length": 1,
                    "max_length": 1800,
                    "placeholder": "Contoh: Rekomendasiin lagu chill yang mirip sama lagu sekarang dong...",
                    "required": true
                }]
            }
        ]
    })
}

pub fn build_ai_notice_card(state: &AppState) -> Value {
    let notice = match ai::ready_state(state) {
        AiReadyState::NoApiKey => ai::AI_DEV_NOTICE,
        AiReadyState::Disabled => ai::AI_DISABLED_NOTICE,
        AiReadyState::Ready => "🟢 AI Chat aktif! Gunakan `/ask`, `/ai`, atau tag `@Bot <pesan>`.",
    };
    json!({
        "embeds": [{
            "title": "🤖 AI Chat",
            "color": 0xF1C40Fu32,
            "description": format!("{notice}\n\nKlik tombol di bawah untuk membuka Menu AI atau menu Voice / Music Bot.")
        }],
        "components": [{
            "type": 1,
            "components": [
                { "type": 2, "style": 1, "label": "🤖 Menu AI", "custom_id": "ai:refresh" },
                { "type": 2, "style": 2, "label": "📖 Semua Menu", "custom_id": "menu:page:0" },
                { "type": 2, "style": 2, "label": "🎛️ Voice", "custom_id": "voice:refresh" },
                { "type": 2, "style": 2, "label": "🎵 Music", "custom_id": "mp:refresh" }
            ]
        }]
    })
}

fn ai_allowed_mentions(include_replied_user: bool) -> Value {
    if include_replied_user {
        json!({
            "parse": ["users"],
            "replied_user": true
        })
    } else {
        json!({
            "parse": ["users"]
        })
    }
}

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
    let allow_actions = !is_dm || is_owner;
    let can_control_voice = if is_dm {
        is_owner
    } else {
        user_can_control_interaction(state, interaction)
    };
    let action_ctx = AiActionContext {
        guild_id,
        user_id,
        username: display_name.to_string(),
        can_control_voice,
        allow_actions,
    };
    match ai::chat(http, state, ch_u64, &action_ctx, prompt, &media).await {
        Ok(reply) => {
            let chunks = ai::split_discord_chunks(&reply, 1950);
            if let Some(first) = chunks.first() {
                let payload = json!({
                    "content": first,
                    "allowed_mentions": ai_allowed_mentions(false)
                });
                if send_interaction_followup(http, app_id, token, payload.clone())
                    .await
                    .is_none()
                {
                    let _ = edit_original_interaction(http, app_id, token, payload).await;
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
    let action_ctx = AiActionContext {
        guild_id,
        user_id: author_id,
        username: author_name.to_string(),
        can_control_voice,
        allow_actions,
    };
    match ai::chat(http, state, channel_id_u64, &action_ctx, prompt, media).await {
        Ok(reply) => {
            let chunks = ai::split_discord_chunks(&reply, 1950);
            for (idx, chunk) in chunks.iter().enumerate() {
                let is_reply = idx == 0 && message_id.is_some();
                send_channel_reply(
                    http,
                    state,
                    channel_id,
                    if idx == 0 { message_id } else { None },
                    json!({
                        "content": chunk,
                        "allowed_mentions": ai_allowed_mentions(is_reply)
                    }),
                )
                .await;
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
    message_id: Option<&str>,
    author_id: Option<u64>,
    author_name: &str,
    cleaned: &str,
) {
    if !ai::is_ready(state) {
        send_channel_reply(
            http,
            state,
            channel_id,
            message_id,
            build_ai_notice_card(state),
        )
        .await;
        return;
    }
    if let Err(wait_secs) = ai::peek_cooldown(state, author_id) {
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
    append_reply_text_note(msg, &mut media);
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
    if let Err(wait_secs) = ai::peek_cooldown(state, author_id) {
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
    append_reply_text_note(msg, &mut media);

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

fn append_reply_text_note(msg: &Value, media: &mut AiMediaPayload) {
    if let Some(ref_msg) = msg.get("referenced_message").filter(|v| v.is_object()) {
        let ref_author = ref_msg
            .pointer("/author/global_name")
            .or_else(|| ref_msg.pointer("/author/username"))
            .and_then(Value::as_str)
            .unwrap_or("User");
        let ref_text = ref_msg
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if !ref_text.is_empty() {
            let short: String = ref_text.chars().take(240).collect();
            media
                .notes
                .push(format!("Teks pesan yang di-reply ({ref_author}): \"{short}\""));
        }
    }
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
            if let Err(wait_secs) = ai::peek_cooldown(state, author_id) {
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
        append_reply_text_note(msg, &mut media);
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
            if let Err(wait_secs) = ai::peek_cooldown(state, author_id) {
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
            append_reply_text_note(msg, &mut media);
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
