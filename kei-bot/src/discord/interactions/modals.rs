use std::{sync::Arc, time::Duration};

use reqwest::Client;
use serde_json::{json, Value};

use super::reply_ephemeral;
use crate::{
    config::LavalinkNodeConfig,
    discord::{
        ai::handle_ai_modal,
        games::handle_game_modal,
        panels_extra::build_playlist_panel,
        rest::{
            edit_original_interaction, send_interaction_callback, user_can_control_interaction,
            user_is_owner_or_admin,
        },
        ui_embeds::build_node_panel,
    },
    music,
    state::AppState,
};

fn extract_modal_field(interaction: &Value, field_id: &str) -> String {
    let Some(rows) = interaction
        .pointer("/data/components")
        .and_then(Value::as_array)
    else {
        return String::new();
    };
    for row in rows {
        if let Some(comps) = row.get("components").and_then(Value::as_array) {
            for comp in comps {
                if comp.get("custom_id").and_then(Value::as_str) == Some(field_id) {
                    return comp
                        .get("value")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_string();
                }
            }
        }
    }
    String::new()
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn handle_modal_submit(
    http: &Client,
    state: &Arc<AppState>,
    interaction: &Value,
    id: &str,
    token: &str,
    user_id: Option<u64>,
    username: String,
) {
    let custom_id = interaction
        .pointer("/data/custom_id")
        .and_then(Value::as_str)
        .unwrap_or("");
    if custom_id == "ai:ask_submit" {
        let prompt = extract_modal_field(interaction, "prompt");
        handle_ai_modal(http, state, interaction, id, token, user_id, &username, &prompt).await;
        return;
    }
    if custom_id.starts_with("gm:bomb_submit:") {
        let val = extract_modal_field(interaction, "number");
        handle_game_modal(http, state, interaction, id, token, user_id, &username, custom_id, &val)
            .await;
        return;
    }
    if custom_id.starts_with("gm:scramble_submit:") {
        let val = extract_modal_field(interaction, "answer");
        handle_game_modal(http, state, interaction, id, token, user_id, &username, custom_id, &val)
            .await;
        return;
    }
    if custom_id == "pl:save_submit" {
        let name = extract_modal_field(interaction, "name");
        let clean_name = crate::music::playlists::sanitize_playlist_name(&name);
        if state.get_playlist_by_name(&clean_name).is_some()
            && !user_can_control_interaction(state, interaction)
        {
            reply_ephemeral(
                http,
                id,
                token,
                "🔒 Playlist dengan nama tersebut sudah ada. Hanya Owner / Admin / Manage Channels yang boleh menimpanya.",
            )
            .await;
            return;
        }
        match state.save_current_playlist(&name, username) {
            Ok((saved_name, count)) => {
                let mut panel = build_playlist_panel(state);
                panel["content"] = json!(format!(
                    "✅ Playlist **`{saved_name}`** (**{count} lagu**) berhasil disimpan!"
                ));
                panel["flags"] = json!(64);
                let _ = send_interaction_callback(
                    http,
                    id,
                    token,
                    json!({ "type": 4, "data": panel }),
                )
                .await;
            }
            Err(err) => {
                reply_ephemeral(http, id, token, &format!("❌ {err}")).await;
            }
        }
        return;
    }
    if custom_id != "node:add_submit" {
        return;
    }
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

    let raw_host = extract_modal_field(interaction, "host");
    let raw_port = extract_modal_field(interaction, "port");
    let raw_password = extract_modal_field(interaction, "password");
    let raw_secure = extract_modal_field(interaction, "secure");
    let raw_label = extract_modal_field(interaction, "label");

    let host = raw_host
        .trim_matches(|c| c == '"' || c == '\'' || c == ' ')
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_start_matches("wss://")
        .trim_start_matches("ws://")
        .split('/')
        .next()
        .unwrap_or("")
        .trim()
        .to_string();

    let port = match raw_port.trim().parse::<u16>() {
        Ok(p) if p > 0 => p,
        _ => {
            reply_ephemeral(
                http,
                id,
                token,
                &format!("❌ Port `{raw_port}` tidak valid. Masukkan angka 1–65535 (contoh `443` atau `2333`)."),
            )
            .await;
            return;
        }
    };

    let password = raw_password
        .trim()
        .trim_matches('"')
        .trim_matches('\'')
        .to_string();

    let host_invalid = host.is_empty()
        || host.contains('@')
        || host.contains(':')
        || host.chars().any(char::is_whitespace)
        || !crate::ai_media::is_safe_public_host(&host);
    if host_invalid || password.is_empty() {
        reply_ephemeral(
            http,
            id,
            token,
            "❌ Host harus berupa domain/IP publik yang valid (tanpa localhost/IP privat/spasi) dan Password tidak boleh kosong.",
        )
        .await;
        return;
    }

    let secure = match raw_secure.to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "y" | "ssl" | "tls" | "on" => true,
        "false" | "0" | "no" | "n" | "http" | "off" => false,
        _ => port == 443,
    };

    let name: String = if raw_label.is_empty() {
        format!("custom-{host}:{port}").chars().take(60).collect()
    } else {
        raw_label.chars().take(40).collect()
    };

    let node = LavalinkNodeConfig {
        name: name.clone(),
        host: host.clone(),
        port,
        password,
        secure,
    };

    // Defer ephemeral response while probing the custom Lavalink node
    let _ = send_interaction_callback(
        http,
        id,
        token,
        json!({ "type": 5, "data": { "flags": 64 } }),
    )
    .await;

    let app_id = match state.application_id.read().ok().and_then(|g| *g) {
        Some(a) => a,
        None => return,
    };

    let ok = crate::ai_media::verify_public_host_dns(&node.host, node.port).await
        && music::lavalink::probe_node(http, &node, false).await;
    if !ok {
        let _ = edit_original_interaction(
            http,
            app_id,
            token,
            json!({
                "content": format!(
                    "❌ Gagal terhubung ke `{}` (`{}:{}` | SSL: `{}`). Pastikan host, port, password, dan opsi SSL benar (Lavalink v4). Node aktif sebelumnya tetap dipertahankan.",
                    node.name, node.host, node.port, node.secure
                )
            }),
        )
        .await;
        return;
    }

    state.log(format!(
        "[Lavalink] Added custom node '{}' ({}:{}, ssl={}) via /node modal.",
        node.name, node.host, node.port, node.secure
    ));
    state.add_custom_lavalink_node(node.clone());
    state.request_lavalink_node(Some(name.clone()));
    tokio::time::sleep(Duration::from_millis(1200)).await;

    let mut panel = build_node_panel(state);
    panel["content"] = json!(format!(
        "✅ Custom node **`{}`** (`{}:{}` | SSL: `{}`) berhasil diverifikasi, disimpan ke `.bin/state.json`, dan langsung dipakai!",
        node.name, node.host, node.port, node.secure
    ));
    let _ = edit_original_interaction(http, app_id, token, panel).await;
}
