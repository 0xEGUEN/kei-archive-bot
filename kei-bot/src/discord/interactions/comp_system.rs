use std::{sync::Arc, time::Duration};

use reqwest::Client;
use serde_json::{json, Value};

use super::reply_ephemeral;
use crate::{
    discord::{
        panels_extra::{build_info_panel, build_settings_panel},
        rest::{
            send_interaction_callback, send_interaction_callback_with_file, user_is_owner_or_admin,
        },
        slash_commands::reset_and_resync_commands,
        ui_embeds::{
            build_add_node_modal, build_menu_hub, build_node_panel, MENU_BANNER_BYTES,
            MENU_BANNER_FILENAME,
        },
    },
    state::{AppState, MusicCommand},
};

pub(super) async fn handle_system_component(
    http: &Client,
    state: &Arc<AppState>,
    interaction: &Value,
    id: &str,
    token: &str,
    guild_id: Option<u64>,
    custom_id: &str,
) {
    if custom_id == "menu:jump" {
        let page = interaction
            .pointer("/data/values/0")
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(0);
        let payload = json!({ "type": 7, "data": build_menu_hub(state, page) });
        let res = if page == 0 {
            send_interaction_callback_with_file(
                http,
                id,
                token,
                payload,
                MENU_BANNER_FILENAME,
                MENU_BANNER_BYTES.to_vec(),
            )
            .await
        } else {
            send_interaction_callback(http, id, token, payload).await
        };
        if let Err(err) = res {
            state.log_err(format!("[Discord UI] {err}"));
        }
        return;
    }

    if custom_id.starts_with("menu:") {
        if let Some(page) = custom_id
            .rsplit(':')
            .next()
            .and_then(|s| s.parse::<usize>().ok())
        {
            let payload = json!({ "type": 7, "data": build_menu_hub(state, page) });
            let res = if page == 0 {
                send_interaction_callback_with_file(
                    http,
                    id,
                    token,
                    payload,
                    MENU_BANNER_FILENAME,
                    MENU_BANNER_BYTES.to_vec(),
                )
                .await
            } else {
                send_interaction_callback(http, id, token, payload).await
            };
            if let Err(err) = res {
                state.log_err(format!("[Discord UI] {err}"));
            }
        }
        return;
    }

    if custom_id == "info:refresh" {
        let payload = json!({ "type": 7, "data": build_info_panel(state) });
        let _ = send_interaction_callback(http, id, token, payload).await;
        return;
    }

    if custom_id.starts_with("set:") {
        if custom_id != "set:refresh" && !user_is_owner_or_admin(state, interaction) {
            reply_ephemeral(
                http,
                id,
                token,
                "🔒 Hanya Owner Bot / Server Administrator yang boleh mengubah Settings.",
            )
            .await;
            return;
        }
        match custom_id {
            "set:public" => {
                let on = state.toggle_public_controls();
                state.log(format!("[Settings] Public Controls -> {on}"));
            }
            "set:autoleave" => {
                let on = state.toggle_auto_leave_empty();
                state.log(format!("[Settings] Auto-Leave Empty -> {on}"));
            }
            "set:dm" => {
                let on = state.toggle_dm_enabled();
                state.log(format!("[Settings] DM Mode -> {on}"));
            }
            "set:vol" => {
                let vol = state.cycle_default_volume();
                state.send_music(MusicCommand::SetVolume(vol));
                state.log(format!("[Settings] Default Volume -> {vol}%"));
            }
            "set:resync" => {
                let http_c = http.clone();
                let st_c = Arc::clone(state);
                tokio::spawn(async move {
                    let _ = reset_and_resync_commands(&http_c, &st_c, guild_id).await;
                });
                reply_ephemeral(
                    http,
                    id,
                    token,
                    "🔄 Slash command sedang di-sync ulang di server ini!",
                )
                .await;
                return;
            }
            "set:refresh" => {}
            _ => return,
        }
        let _ = send_interaction_callback(
            http,
            id,
            token,
            json!({ "type": 7, "data": build_settings_panel(state) }),
        )
        .await;
        return;
    }

    if custom_id.starts_with("node:") {
        match custom_id {
            "node:add_modal" => {
                if !user_is_owner_or_admin(state, interaction) {
                    reply_ephemeral(
                        http,
                        id,
                        token,
                        "🔒 Hanya Owner / Administrator yang boleh menambahkan custom node.",
                    )
                    .await;
                    return;
                }
                let _ = send_interaction_callback(http, id, token, build_add_node_modal()).await;
                return;
            }
            "node:clear_custom" => {
                if !user_is_owner_or_admin(state, interaction) {
                    reply_ephemeral(
                        http,
                        id,
                        token,
                        "🔒 Hanya Owner / Administrator yang boleh menghapus custom node.",
                    )
                    .await;
                    return;
                }
                let removed = state.clear_custom_lavalink_nodes();
                state.log(format!("[Lavalink] Cleared {removed} custom node(s) via /node."));
                if removed > 0 {
                    state.request_lavalink_node(None);
                    tokio::time::sleep(Duration::from_millis(600)).await;
                }
            }
            "node:next" => {
                if !user_is_owner_or_admin(state, interaction) {
                    reply_ephemeral(
                        http,
                        id,
                        token,
                        "🔒 Hanya Owner / Administrator yang boleh mengganti node Lavalink.",
                    )
                    .await;
                    return;
                }
                state.request_lavalink_node(None);
                tokio::time::sleep(Duration::from_millis(900)).await;
            }
            "node:select" => {
                if !user_is_owner_or_admin(state, interaction) {
                    reply_ephemeral(
                        http,
                        id,
                        token,
                        "🔒 Hanya Owner / Administrator yang boleh mengganti node Lavalink.",
                    )
                    .await;
                    return;
                }
                if let Some(chosen) = interaction
                    .pointer("/data/values/0")
                    .and_then(Value::as_str)
                {
                    state.log(format!("[Lavalink] Switching node to '{chosen}' via /node menu..."));
                    state.request_lavalink_node(Some(chosen.to_string()));
                    tokio::time::sleep(Duration::from_millis(900)).await;
                }
            }
            "node:refresh" => {}
            _ => return,
        }
        let payload = json!({ "type": 7, "data": build_node_panel(state) });
        let _ = send_interaction_callback(http, id, token, payload).await;
    }
}
