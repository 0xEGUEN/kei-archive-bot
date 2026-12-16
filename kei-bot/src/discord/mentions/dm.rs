use std::sync::Arc;

use reqwest::Client;
use serde_json::{json, Value};

use crate::{
    discord::{
        admin::handle_owner_avatar_message,
        ai::{display_name_from_msg, handle_ai_dm_message, handle_ai_mention},
        media_cmd::handle_media_mention,
        panels_extra::{build_info_panel, build_settings_panel},
        rest::send_channel_reply,
        ui_embeds::build_menu_hub,
    },
    state::AppState,
};

pub(super) async fn handle_dm_message(
    http: &Client,
    state: &Arc<AppState>,
    msg: &Value,
    channel_id: &str,
    channel_id_u64: u64,
    cleaned: &str,
) {
    if !state.is_dm_enabled() {
        return;
    }
    let author_id = msg
        .pointer("/author/id")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok());
    let author_name = display_name_from_msg(msg);
    let cleaned_lower = cleaned.to_ascii_lowercase();

    if cleaned.starts_with("//") {
        return;
    }
    if handle_ai_mention(
        http,
        state,
        msg,
        channel_id,
        channel_id_u64,
        None,
        author_id,
        &author_name,
        cleaned,
        &cleaned_lower,
    )
    .await
    {
        return;
    }
    if handle_media_mention(http, state, channel_id, None, &author_name, cleaned).await {
        return;
    }
    if handle_owner_avatar_message(
        http,
        state,
        channel_id,
        None,
        msg,
        &author_name,
        cleaned,
        &cleaned_lower,
    )
    .await
    {
        return;
    }

    let dm_panel: Option<Value> = if matches!(
        cleaned_lower.as_str(),
        "help" | "list" | "menus" | "commands" | "menu"
    ) {
        Some(build_menu_hub(state, 0))
    } else if matches!(cleaned_lower.as_str(), "info" | "stats" | "about" | "invite") {
        Some(build_info_panel(state))
    } else if matches!(cleaned_lower.as_str(), "settings" | "setting" | "config") {
        if state.is_bot_owner(author_id) {
            Some(build_settings_panel(state))
        } else {
            Some(json!({ "content": "🔒 Pengaturan bot di DM hanya bisa dibuka oleh Owner Bot." }))
        }
    } else if cleaned_lower == "ping" {
        let ping_text = state
            .ping_ms()
            .map(|ms| format!("{ms} ms"))
            .unwrap_or_else(|| "measuring...".to_string());
        Some(json!({ "content": format!("🏓 Pong! `{ping_text}` (DM Mode aktif)") }))
    } else {
        None
    };

    if let Some(payload) = dm_panel {
        send_channel_reply(http, state, channel_id, None, payload).await;
        return;
    }

    if cleaned.is_empty() && !crate::ai_media::has_discord_media(msg) {
        return;
    }

    handle_ai_dm_message(
        http,
        state,
        msg,
        channel_id,
        channel_id_u64,
        author_id,
        &author_name,
        cleaned,
    )
    .await;
}
