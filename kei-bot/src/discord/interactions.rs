use std::{sync::Arc, time::Duration};

use reqwest::Client;
use serde_json::{json, Value};

use crate::{
    config::{activity_type_label, parse_activity_type, LavalinkNodeConfig, PresenceConfig},
    discord::{
        rest::{
            edit_original_interaction, ensure_voice_for_play, send_interaction_callback,
            user_can_control_interaction, user_is_owner_or_admin,
        },
        ui_embeds::{
            build_add_node_modal, build_leave_reply, build_menu_hub, build_music_panel,
            build_node_panel, build_queue_embed, build_voice_panel,
        },
    },
    music,
    state::{format_track_duration, AppState, BotCommand, MusicCommand},
};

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
            handle_component(&http, &state, &interaction, id, token, guild_id).await;
        }
        5 => {
            handle_modal_submit(&http, &state, &interaction, id, token).await;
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
        "voice" => {
            let payload = json!({
                "type": 4,
                "data": build_voice_panel(state)
            });
            if let Err(err) = send_interaction_callback(http, id, token, payload).await {
                state.log_err(format!("[Discord UI] {err}"));
            }
        }
        "leave" => {
            if !user_can_control_interaction(state, interaction) {
                let _ = send_interaction_callback(
                    http,
                    id,
                    token,
                    json!({
                        "type": 4,
                        "data": {
                            "content": "Kamu perlu permission **Manage Channels / Move Members / Administrator** (atau Owner bot) untuk mengeluarkan bot dari voice channel.",
                            "flags": 64
                        }
                    }),
                )
                .await;
                return;
            }
            let prev_ch = state.channel_id();
            let was_active = state.target().is_some() && !state.is_paused();
            state.send_cmd(BotCommand::Leave(guild_id));
            tokio::time::sleep(Duration::from_millis(120)).await;
            let payload = json!({
                "type": 4,
                "data": build_leave_reply(state, prev_ch, was_active)
            });
            if let Err(err) = send_interaction_callback(http, id, token, payload).await {
                state.log_err(format!("[Discord UI] {err}"));
            }
        }
        "play" => {
            let query = interaction
                .pointer("/data/options/0/value")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();

            if let Err(err) = send_interaction_callback(http, id, token, json!({ "type": 5 })).await
            {
                state.log_err(format!("[Discord UI] {err}"));
                return;
            }

            ensure_voice_for_play(state, guild_id, user_id);
            let app_id = state.application_id.read().ok().and_then(|g| *g).unwrap_or(0);

            if state.target().is_none() {
                edit_original_interaction(
                    http,
                    app_id,
                    token,
                    json!({
                        "content": "Bot belum berada di voice channel. Masuk ke voice channel dulu lalu jalankan `/play`, atau pilih channel lewat `/voice`."
                    }),
                )
                .await;
                return;
            }

            match music::resolve_input(http, state, &query, username, user_id).await {
                Ok(music::ResolvedInput::Single(track)) => {
                    let title = track.title.clone();
                    let url = track.webpage_url.clone();
                    let dur = format_track_duration(track.duration_secs);
                    let was_playing = state.current_track().is_some();
                    let pos = state.queue_snapshot().len() + 1;

                    state.send_music(MusicCommand::Enqueue(track));

                    if was_playing {
                        edit_original_interaction(
                            http,
                            app_id,
                            token,
                            json!({
                                "embeds": [{
                                    "title": "➕ Ditambahkan ke Antrean",
                                    "color": 0x2ECC71u32,
                                    "description": format!("Antrean **#{pos}**:\n💿 [{title}]({url}) `({dur})`")
                                }]
                            }),
                        )
                        .await;
                    } else {
                        tokio::time::sleep(Duration::from_millis(200)).await;
                        if let Some((ch_id, msg_id)) = edit_original_interaction(
                            http,
                            app_id,
                            token,
                            build_music_panel(state),
                        )
                        .await
                        {
                            state.set_music_panel_target(ch_id, msg_id);
                        }
                    }
                }
                Ok(music::ResolvedInput::Playlist { name, tracks }) => {
                    let count = tracks.len();
                    let was_playing = state.current_track().is_some();
                    for track in tracks {
                        state.send_music(MusicCommand::Enqueue(track));
                    }
                    if was_playing {
                        edit_original_interaction(
                            http,
                            app_id,
                            token,
                            json!({
                                "embeds": [{
                                    "title": "📀 Playlist / Album Spotify Ditambahkan",
                                    "color": 0x1DB954u32,
                                    "description": format!("**{name}** — **{count} lagu** dimasukkan ke antrean! Cek daftar dengan `/queue`.")
                                }]
                            }),
                        )
                        .await;
                    } else {
                        tokio::time::sleep(Duration::from_millis(250)).await;
                        if let Some((ch_id, msg_id)) = edit_original_interaction(
                            http,
                            app_id,
                            token,
                            build_music_panel(state),
                        )
                        .await
                        {
                            state.set_music_panel_target(ch_id, msg_id);
                        }
                    }
                }
                Err(err) => {
                    edit_original_interaction(
                        http,
                        app_id,
                        token,
                        json!({ "content": format!("❌ {err}") }),
                    )
                    .await;
                }
            }
        }
        "skip" => {
            state.send_music(MusicCommand::Skip);
            let _ = send_interaction_callback(
                http,
                id,
                token,
                json!({ "type": 4, "data": { "content": "⏭️ Lagu dilewati." } }),
            )
            .await;
        }
        "stop" => {
            state.send_music(MusicCommand::Stop);
            let _ = send_interaction_callback(
                http,
                id,
                token,
                json!({
                    "type": 4,
                    "data": { "content": "⏹️ Musik dihentikan dan antrean dikosongkan (bot tetap stay di voice)." }
                }),
            )
            .await;
        }
        "queue" => {
            let _ = send_interaction_callback(
                http,
                id,
                token,
                json!({ "type": 4, "data": build_queue_embed(state) }),
            )
            .await;
        }
        "status" => {
            if !user_is_owner_or_admin(state, interaction) {
                let _ = send_interaction_callback(
                    http,
                    id,
                    token,
                    json!({
                        "type": 4,
                        "data": {
                            "content": "🔒 Hanya Owner bot (`OWNER_ID`) / Administrator yang boleh mengubah status bot.",
                            "flags": 64
                        }
                    }),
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
            let _ = send_interaction_callback(
                http,
                id,
                token,
                json!({
                    "type": 4,
                    "data": {
                        "content": format!("✅ Status bot diubah menjadi: **{label} `{new_text}`** (`{new_online}`)."),
                        "flags": 64
                    }
                }),
            )
            .await;
        }
        "node" => {
            let payload = json!({ "type": 4, "data": build_node_panel(state) });
            let _ = send_interaction_callback(http, id, token, payload).await;
        }
        "help" => {
            let payload = json!({ "type": 4, "data": build_menu_hub(state, 0) });
            let _ = send_interaction_callback(http, id, token, payload).await;
        }
        _ => {}
    }
}

async fn handle_component(
    http: &Client,
    state: &Arc<AppState>,
    interaction: &Value,
    id: &str,
    token: &str,
    guild_id: Option<u64>,
) {
    let custom_id = interaction
        .pointer("/data/custom_id")
        .and_then(Value::as_str)
        .unwrap_or("");

    let is_public_btn = custom_id.starts_with("music:")
        || custom_id.starts_with("mp:")
        || custom_id.starts_with("node:")
        || custom_id.starts_with("menu:");
    if !is_public_btn
        && custom_id != "voice:refresh"
        && !user_can_control_interaction(state, interaction)
    {
        let denied = json!({
            "type": 4,
            "data": {
                "content": "Kamu perlu permission **Manage Channels / Move Members / Administrator** untuk mengatur voice bot ini.",
                "flags": 64
            }
        });
        let _ = send_interaction_callback(http, id, token, denied).await;
        return;
    }

    if custom_id.starts_with("menu:") {
        if let Some(page) = custom_id
            .rsplit(':')
            .next()
            .and_then(|s| s.parse::<usize>().ok())
        {
            let payload = json!({ "type": 7, "data": build_menu_hub(state, page) });
            if let Err(err) = send_interaction_callback(http, id, token, payload).await {
                state.log_err(format!("[Discord UI] {err}"));
            }
        }
        return;
    }

    if custom_id.starts_with("node:") {
        match custom_id {
            "node:add_modal" => {
                if !user_is_owner_or_admin(state, interaction)
                    && !user_can_control_interaction(state, interaction)
                {
                    let _ = send_interaction_callback(
                        http,
                        id,
                        token,
                        json!({
                            "type": 4,
                            "data": {
                                "content": "🔒 Hanya Owner / Admin / Manage Channels yang boleh menambahkan custom node.",
                                "flags": 64
                            }
                        }),
                    )
                    .await;
                    return;
                }
                let _ = send_interaction_callback(http, id, token, build_add_node_modal()).await;
                return;
            }
            "node:clear_custom" => {
                if !user_is_owner_or_admin(state, interaction)
                    && !user_can_control_interaction(state, interaction)
                {
                    let _ = send_interaction_callback(
                        http,
                        id,
                        token,
                        json!({
                            "type": 4,
                            "data": {
                                "content": "🔒 Hanya Owner / Admin yang boleh menghapus custom node.",
                                "flags": 64
                            }
                        }),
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
                state.request_lavalink_node(None);
                tokio::time::sleep(Duration::from_millis(900)).await;
            }
            "node:select" => {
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
        return;
    }

    if custom_id.starts_with("mp:") {
        if let (Some(ch), Some(mid)) = (
            interaction
                .get("channel_id")
                .and_then(Value::as_str)
                .and_then(|s| s.parse::<u64>().ok()),
            interaction
                .pointer("/message/id")
                .and_then(Value::as_str)
                .and_then(|s| s.parse::<u64>().ok()),
        ) {
            state.set_music_panel_target(ch, mid);
        }

        if custom_id == "mp:queue" {
            let mut data = build_queue_embed(state);
            data["flags"] = json!(64);
            let _ =
                send_interaction_callback(http, id, token, json!({ "type": 4, "data": data })).await;
            return;
        }

        match custom_id {
            "mp:vol_down" => {
                state.send_music(MusicCommand::VolumeDown);
                tokio::time::sleep(Duration::from_millis(120)).await;
            }
            "mp:vol_up" => {
                state.send_music(MusicCommand::VolumeUp);
                tokio::time::sleep(Duration::from_millis(120)).await;
            }
            "mp:back" => {
                state.send_music(MusicCommand::Back);
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            "mp:pause" => {
                state.send_music(MusicCommand::TogglePause);
                tokio::time::sleep(Duration::from_millis(120)).await;
            }
            "mp:skip" => {
                state.send_music(MusicCommand::Skip);
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            "mp:stop" => {
                state.send_music(MusicCommand::Stop);
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
            "mp:shuffle" => {
                state.send_music(MusicCommand::Shuffle);
                tokio::time::sleep(Duration::from_millis(120)).await;
            }
            "mp:loop" => {
                state.send_music(MusicCommand::CycleLoop);
                tokio::time::sleep(Duration::from_millis(120)).await;
            }
            "mp:autoplay" => {
                state.send_music(MusicCommand::ToggleAutoplay);
                tokio::time::sleep(Duration::from_millis(120)).await;
            }
            "mp:refresh" => {}
            _ => return,
        }

        let payload = json!({ "type": 7, "data": build_music_panel(state) });
        if let Err(err) = send_interaction_callback(http, id, token, payload).await {
            state.log_err(format!("[Discord UI] {err}"));
        }
        return;
    }

    match custom_id {
        "voice:join" => {
            state.send_cmd(BotCommand::JoinOrReconnect);
            tokio::time::sleep(Duration::from_millis(180)).await;
        }
        "voice:leave" => {
            state.send_cmd(BotCommand::Leave(guild_id));
            tokio::time::sleep(Duration::from_millis(120)).await;
        }
        "voice:mute" => {
            state.send_cmd(BotCommand::ToggleMute);
            tokio::time::sleep(Duration::from_millis(120)).await;
        }
        "voice:deaf" => {
            state.send_cmd(BotCommand::ToggleDeaf);
            tokio::time::sleep(Duration::from_millis(120)).await;
        }
        "voice:channel" => {
            let target_gid = guild_id.or_else(|| state.guild_id());
            let channel_id = interaction
                .pointer("/data/values/0")
                .and_then(Value::as_str)
                .and_then(|s| s.parse::<u64>().ok());

            if let (Some(gid), Some(cid)) = (target_gid, channel_id) {
                state.send_cmd(BotCommand::SetTarget {
                    guild_id: gid,
                    channel_id: cid,
                });
                tokio::time::sleep(Duration::from_millis(180)).await;
            }
        }
        "music:pause" => {
            state.send_music(MusicCommand::TogglePause);
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        "music:skip" => {
            state.send_music(MusicCommand::Skip);
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        "music:stop" => {
            state.send_music(MusicCommand::Stop);
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        "voice:refresh" => {}
        _ => return,
    }

    let payload = json!({ "type": 7, "data": build_voice_panel(state) });
    if let Err(err) = send_interaction_callback(http, id, token, payload).await {
        state.log_err(format!("[Discord UI] {err}"));
    }
}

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

async fn handle_modal_submit(
    http: &Client,
    state: &Arc<AppState>,
    interaction: &Value,
    id: &str,
    token: &str,
) {
    let custom_id = interaction
        .pointer("/data/custom_id")
        .and_then(Value::as_str)
        .unwrap_or("");
    if custom_id != "node:add_submit" {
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
            let _ = send_interaction_callback(
                http,
                id,
                token,
                json!({
                    "type": 4,
                    "data": {
                        "content": format!("❌ Port `{raw_port}` tidak valid. Masukkan angka 1–65535 (contoh `443` atau `2333`)."),
                        "flags": 64
                    }
                }),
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

    if host.is_empty() || password.is_empty() {
        let _ = send_interaction_callback(
            http,
            id,
            token,
            json!({
                "type": 4,
                "data": {
                    "content": "❌ Host dan Password tidak boleh kosong.",
                    "flags": 64
                }
            }),
        )
        .await;
        return;
    }

    let secure = match raw_secure.to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "y" | "ssl" | "tls" | "on" => true,
        "false" | "0" | "no" | "n" | "http" | "off" => false,
        _ => port == 443,
    };

    let name = if raw_label.is_empty() {
        format!("custom-{host}:{port}")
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

    let ok = music::lavalink::probe_node(http, &node, false).await;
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
