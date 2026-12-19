use std::sync::Arc;

use reqwest::Client;
use serde_json::{json, Value};

use super::reply_ephemeral;
use crate::{
    config::{activity_type_label, parse_activity_type, PresenceConfig},
    discord::{
        panels_extra::{build_info_panel, build_settings_panel},
        rest::{
            send_interaction_callback, send_interaction_callback_with_file, user_is_owner_or_admin,
        },
        ui_embeds::{build_menu_hub, build_node_panel, MENU_BANNER_BYTES, MENU_BANNER_FILENAME},
    },
    state::{AppState, BotCommand},
};

pub(super) async fn handle_system_slash(
    http: &Client,
    state: &Arc<AppState>,
    interaction: &Value,
    id: &str,
    token: &str,
    name: &str,
) {
    match name {
        "status" => {
            if !user_is_owner_or_admin(state, interaction) {
                reply_ephemeral(
                    http,
                    id,
                    token,
                    "🔒 Hanya Owner bot (`OWNER_ID`) / Administrator yang boleh mengubah status bot.",
                )
                .await;
                return;
            }

            let current = state.get_presence();
            let mut new_text = current.activity_text;
            let mut new_type = current.activity_type;
            let mut new_online = current.online_status;

            if let Some(opts) = interaction.pointer("/data/options").and_then(Value::as_array) {
                for opt in opts {
                    let opt_name = opt.get("name").and_then(Value::as_str).unwrap_or("");
                    let opt_val = opt.get("value").and_then(Value::as_str).unwrap_or("");
                    match opt_name {
                        "text" => new_text = opt_val.trim().to_string(),
                        "type" => new_type = parse_activity_type(opt_val),
                        "online" if matches!(opt_val, "online" | "idle" | "dnd" | "invisible") => {
                            new_online = opt_val.to_string();
                        }
                        _ => {}
                    }
                }
            }

            state.send_cmd(BotCommand::UpdatePresence(PresenceConfig {
                online_status: new_online.clone(),
                activity_type: new_type,
                activity_text: new_text.clone(),
            }));

            let label = activity_type_label(new_type);
            reply_ephemeral(
                http,
                id,
                token,
                &format!("✅ Status bot diubah menjadi: **{label} `{new_text}`** (`{new_online}`)."),
            )
            .await;
        }
        "node" => {
            let _ = send_interaction_callback(
                http,
                id,
                token,
                json!({ "type": 4, "data": build_node_panel(state) }),
            )
            .await;
        }
        "help" => {
            let _ = send_interaction_callback_with_file(
                http,
                id,
                token,
                json!({ "type": 4, "data": build_menu_hub(state, 0) }),
                MENU_BANNER_FILENAME,
                MENU_BANNER_BYTES.to_vec(),
            )
            .await;
        }
        "info" => {
            let _ = send_interaction_callback(
                http,
                id,
                token,
                json!({ "type": 4, "data": build_info_panel(state) }),
            )
            .await;
        }
        "settings" => {
            let _ = send_interaction_callback(
                http,
                id,
                token,
                json!({ "type": 4, "data": build_settings_panel(state) }),
            )
            .await;
        }
        _ => {}
    }
}
