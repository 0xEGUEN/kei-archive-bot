mod comp_music;
mod comp_system;
mod modals;
mod slash_music;
mod slash_system;

use std::sync::Arc;

use reqwest::Client;
use serde_json::{json, Value};

use crate::{
    discord::{
        admin::{handle_admin_component, handle_admin_slash, handle_setavatar_slash},
        ai::{
            handle_ai_ask_slash, handle_ai_component, handle_ai_menu_slash,
            handle_ai_reset_slash, handle_ai_voice_slash,
        },
        antiphish::{handle_antiphish_component, handle_antiphish_slash},
        games::{handle_game_component, handle_game_slash},
        media_cmd::{handle_media_component, handle_media_slash},
        moderation::{handle_mod_component, handle_mod_slash, is_mod_slash_command},
        rest::{send_interaction_callback, user_can_control_interaction},
    },
    state::AppState,
};

pub(super) async fn reply_ephemeral(http: &Client, id: &str, token: &str, msg: &str) {
    let _ = send_interaction_callback(
        http,
        id,
        token,
        json!({
            "type": 4,
            "data": { "content": msg, "flags": 64 }
        }),
    )
    .await;
}

pub async fn handle_interaction(http: Client, state: Arc<AppState>, interaction: Value) {
    let Some(id) = interaction.get("id").and_then(Value::as_str) else {
        return;
    };
    let Some(token) = interaction.get("token").and_then(Value::as_str) else {
        return;
    };
    let kind = interaction.get("type").and_then(Value::as_u64).unwrap_or(0);
    let guild_id = interaction
        .get("guild_id")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok());
    let user_id = interaction
        .pointer("/member/user/id")
        .or_else(|| interaction.pointer("/user/id"))
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok());
    let username = interaction
        .pointer("/member/user/username")
        .or_else(|| interaction.pointer("/user/username"))
        .and_then(Value::as_str)
        .unwrap_or("User")
        .to_string();

    match kind {
        2 => {
            handle_slash_command(&http, &state, &interaction, id, token, guild_id, user_id, username)
                .await;
        }
        3 => {
            handle_component(&http, &state, &interaction, id, token, guild_id, user_id, username)
                .await;
        }
        5 => {
            modals::handle_modal_submit(&http, &state, &interaction, id, token, user_id, username)
                .await;
        }
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_slash_command(
    http: &Client,
    state: &Arc<AppState>,
    interaction: &Value,
    id: &str,
    token: &str,
    guild_id: Option<u64>,
    user_id: Option<u64>,
    username: String,
) {
    let name = interaction
        .pointer("/data/name")
        .and_then(Value::as_str)
        .unwrap_or("");

    match name {
        "voice" | "leave" | "play" | "skip" | "stop" | "queue" | "search" | "lyrics" | "seek"
        | "playlist" | "timer" => {
            slash_music::handle_music_slash(
                http,
                state,
                interaction,
                id,
                token,
                guild_id,
                user_id,
                username,
                name,
            )
            .await;
        }
        "status" | "node" | "help" | "info" | "settings" => {
            slash_system::handle_system_slash(http, state, interaction, id, token, name).await;
        }
        "admin" => handle_admin_slash(http, state, interaction, id, token).await,
        "antiphish" => handle_antiphish_slash(http, state, interaction, id, token, &username).await,
        "game" => handle_game_slash(http, state, interaction, id, token, guild_id, user_id).await,
        "setavatar" => handle_setavatar_slash(http, state, interaction, id, token, user_id, &username).await,
        "ai" => handle_ai_menu_slash(http, state, interaction, id, token).await,
        "ask" => {
            handle_ai_ask_slash(http, state, interaction, id, token, user_id, &username).await;
        }
        "ai-reset" => handle_ai_reset_slash(http, state, interaction, id, token).await,
        "ai-voice" => handle_ai_voice_slash(http, state, id, token).await,
        "gif" | "image" => {
            handle_media_slash(http, state, interaction, id, token, &username, name).await;
        }
        other if is_mod_slash_command(other) => {
            handle_mod_slash(
                http, state, interaction, id, token, guild_id, user_id, &username, other,
            )
            .await;
        }
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_component(
    http: &Client,
    state: &Arc<AppState>,
    interaction: &Value,
    id: &str,
    token: &str,
    guild_id: Option<u64>,
    user_id: Option<u64>,
    username: String,
) {
    let custom_id = interaction
        .pointer("/data/custom_id")
        .and_then(Value::as_str)
        .unwrap_or("");

    let is_public_btn = custom_id.starts_with("music:")
        || custom_id.starts_with("mp:")
        || custom_id.starts_with("node:")
        || custom_id.starts_with("menu:")
        || custom_id.starts_with("search:")
        || custom_id.starts_with("lyrics:")
        || custom_id.starts_with("pl:")
        || custom_id.starts_with("timer:")
        || custom_id.starts_with("set:")
        || custom_id.starts_with("admin:")
        || custom_id.starts_with("ap:")
        || custom_id.starts_with("gm:")
        || custom_id.starts_with("ai:")
        || custom_id.starts_with("mod:")
        || custom_id.starts_with("media:")
        || custom_id.starts_with("info:");
    if !is_public_btn
        && custom_id != "voice:refresh"
        && !user_can_control_interaction(state, interaction)
    {
        reply_ephemeral(
            http,
            id,
            token,
            "Kamu perlu permission **Manage Channels / Move Members / Administrator** untuk mengatur voice bot ini.",
        )
        .await;
        return;
    }

    if custom_id.starts_with("menu:")
        || custom_id == "info:refresh"
        || custom_id.starts_with("set:")
        || custom_id.starts_with("node:")
    {
        comp_system::handle_system_component(http, state, interaction, id, token, guild_id, custom_id)
            .await;
        return;
    }

    if custom_id.starts_with("admin:") {
        handle_admin_component(
            http, state, interaction, id, token, guild_id, &username, custom_id,
        )
        .await;
        return;
    }
    if custom_id.starts_with("ap:") {
        handle_antiphish_component(
            http, state, interaction, id, token, guild_id, &username, custom_id,
        )
        .await;
        return;
    }
    if custom_id.starts_with("gm:") {
        handle_game_component(
            http, state, interaction, id, token, guild_id, user_id, &username, custom_id,
        )
        .await;
        return;
    }
    if custom_id.starts_with("ai:") {
        handle_ai_component(http, state, interaction, id, token, &username, custom_id).await;
        return;
    }
    if custom_id.starts_with("media:") {
        handle_media_component(http, state, id, token, &username, custom_id).await;
        return;
    }
    if custom_id.starts_with("mod:") {
        handle_mod_component(
            http, state, interaction, id, token, guild_id, &username, custom_id,
        )
        .await;
        return;
    }

    comp_music::handle_music_component(
        http,
        state,
        interaction,
        id,
        token,
        guild_id,
        user_id,
        username,
        custom_id,
    )
    .await;
}
