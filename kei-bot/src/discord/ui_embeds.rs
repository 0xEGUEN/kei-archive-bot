use std::sync::Arc;

use reqwest::Client;
use serde_json::{json, Value};

use crate::{
    discord::rest::DISCORD_API,
    music::lavalink,
    state::{format_duration, format_track_duration, AppState, VoiceStatus},
};

pub fn build_add_node_modal() -> Value {
    json!({
        "type": 9,
        "data": {
            "custom_id": "node:add_submit",
            "title": "Tambah Lavalink Node Sendiri",
            "components": [
                {
                    "type": 1,
                    "components": [{
                        "type": 4,
                        "custom_id": "host",
                        "label": "Host / Domain / IP",
                        "style": 1,
                        "required": true,
                        "placeholder": "lavalink-free.cratehost.in"
                    }]
                },
                {
                    "type": 1,
                    "components": [{
                        "type": 4,
                        "custom_id": "port",
                        "label": "Port",
                        "style": 1,
                        "required": true,
                        "value": "443",
                        "placeholder": "443 atau 2333"
                    }]
                },
                {
                    "type": 1,
                    "components": [{
                        "type": 4,
                        "custom_id": "password",
                        "label": "Password",
                        "style": 1,
                        "required": true,
                        "placeholder": "youshallnotpass"
                    }]
                },
                {
                    "type": 1,
                    "components": [{
                        "type": 4,
                        "custom_id": "secure",
                        "label": "Secure SSL? (true / false)",
                        "style": 1,
                        "required": false,
                        "value": "true",
                        "placeholder": "true (port 443) atau false (HTTP)"
                    }]
                },
                {
                    "type": 1,
                    "components": [{
                        "type": 4,
                        "custom_id": "label",
                        "label": "Nama Node (opsional)",
                        "style": 1,
                        "required": false,
                        "placeholder": "node-pribadi"
                    }]
                }
            ]
        }
    })
}

pub fn build_node_panel(state: &AppState) -> Value {
    let active = state.active_lavalink();
    let voice_ok = state.is_lavalink_voice_connected();
    let nodes = lavalink::available_nodes(state);
    let custom_nodes = state.custom_lavalink_nodes();
    let has_custom = !custom_nodes.is_empty();

    let (active_name, active_url, color) = match &active {
        Some(s) => (
            format!("🟢 `{}`", s.name),
            format!("`{}`", s.base_url),
            if voice_ok { 0x2ECC71u32 } else { 0xF1C40Fu32 },
        ),
        None => (
            "🟡 *Menghubungkan...*".to_string(),
            "`-`".to_string(),
            0xE67E22u32,
        ),
    };

    let options: Vec<Value> = nodes
        .iter()
        .take(25)
        .map(|n| {
            let is_cur = active.as_ref().map(|a| a.name == n.name).unwrap_or(false);
            let is_custom = custom_nodes
                .iter()
                .any(|c| c.host.eq_ignore_ascii_case(&n.host) && c.port == n.port);
            let prefix = if is_custom { "⭐ " } else { "" };
            let label = if is_cur {
                format!("{prefix}{} (Aktif)", n.name)
            } else {
                format!("{prefix}{}", n.name)
            };
            json!({
                "label": label.chars().take(100).collect::<String>(),
                "value": n.name,
                "description": format!("{}:{} ({})", n.host, n.port, if n.secure { "SSL" } else { "HTTP" }),
                "default": is_cur
            })
        })
        .collect();

    let mut components = vec![json!({
        "type": 1,
        "components": [
            {
                "type": 2,
                "style": 3,
                "label": "➕ Tambah Node",
                "custom_id": "node:add_modal"
            },
            {
                "type": 2,
                "style": 1,
                "label": "🔄 Pindah Node",
                "custom_id": "node:next"
            },
            {
                "type": 2,
                "style": 4,
                "label": "🗑️ Hapus Custom",
                "custom_id": "node:clear_custom",
                "disabled": !has_custom
            },
            {
                "type": 2,
                "style": 2,
                "label": "🔃 Refresh",
                "custom_id": "node:refresh"
            }
        ]
    })];

    if !options.is_empty() {
        components.push(json!({
            "type": 1,
            "components": [
                {
                    "type": 3,
                    "custom_id": "node:select",
                    "placeholder": "Pilih server audio Lavalink...",
                    "options": options
                }
            ]
        }));
    }

    json!({
        "embeds": [
            {
                "title": "🌐 Server Audio (Lavalink Node Panel)",
                "color": color,
                "description": "Ganti server lewat dropdown, atau klik **➕ Tambah Node** untuk memasukkan server Lavalink sendiri (otomatis disimpan).",
                "fields": [
                    { "name": "Node Aktif", "value": active_name, "inline": true },
                    { "name": "Voice Audio", "value": if voice_ok { "🟢 Terhubung" } else { "⚪ Standby" }, "inline": true },
                    { "name": "Volume", "value": format!("`{}%`", state.volume_percent()), "inline": true },
                    { "name": "Endpoint", "value": active_url, "inline": false }
                ],
                "footer": { "text": format!("Custom nodes tersimpan: {} • Volume 100% paling lancar (passthrough)", custom_nodes.len()) }
            }
        ],
        "components": components
    })
}

pub fn build_queue_embed(state: &AppState) -> Value {
    let now = state.current_track();
    let queue = state.queue_snapshot();
    let paused = state.is_music_paused();

    let mut desc = String::new();
    match now {
        Some(t) => {
            let icon = if paused { "⏸️" } else { "🎶" };
            let dur = format_track_duration(t.duration_secs);
            desc.push_str(&format!(
                "**Sedang Diputar:**\n{icon} [{}]({}) `({})` — req: {}\n\n",
                t.title, t.webpage_url, dur, t.requested_by
            ));
        }
        None => {
            desc.push_str("**Sedang Diputar:** *Tidak ada musik*\n\n");
        }
    }

    if queue.is_empty() {
        desc.push_str("**Antrean:** *Kosong*");
    } else {
        desc.push_str(&format!("**Antrean ({} lagu):**\n", queue.len()));
        for (i, t) in queue.iter().take(10).enumerate() {
            let dur = format_track_duration(t.duration_secs);
            desc.push_str(&format!(
                "`{}.` [{}]({}) `({})`\n",
                i + 1,
                t.title,
                t.webpage_url,
                dur
            ));
        }
        if queue.len() > 10 {
            desc.push_str(&format!("*...dan {} lagu lainnya*", queue.len() - 10));
        }
    }

    json!({
        "embeds": [
            {
                "title": "🎵 Antrean Musik",
                "color": 0x5865F2u32,
                "description": desc
            }
        ]
    })
}

pub fn build_music_panel(state: &AppState) -> Value {
    let now = state.current_track();
    let queue_len = state.queue_snapshot().len();
    let has_history = state.has_history();
    let paused = state.is_music_paused();
    let loop_mode = state.loop_mode();
    let loop_label = state.loop_mode_label();
    let autoplay = state.is_autoplay();
    let vol = state.volume_percent();
    let node_label = state
        .active_lavalink()
        .map(|s| s.name)
        .unwrap_or_else(|| "connecting".to_string());
    let bot_icon = state.bot_avatar_url.read().ok().and_then(|g| g.clone());

    let mut author_obj = json!({ "name": "MUSIC PANEL" });
    if let Some(icon) = bot_icon {
        author_obj["icon_url"] = json!(icon);
    }

    let has_music = now.is_some();
    let (mut embed, thumb) = match now {
        Some(t) => {
            let req_display = match t.requested_by_id {
                Some(uid) => format!("<@{uid}>"),
                None => format!("`{}`", t.requested_by),
            };
            let dur = format_track_duration(t.duration_secs);
            let status_note = if paused { "⏸️ Paused • " } else { "" };
            let footer_text = format!(
                "{status_note}Vol: {vol}% • Loop: {loop_label} • AutoPlay: {} • Antrean: {queue_len} • Node: {node_label}",
                if autoplay { "On" } else { "Off" }
            );

            let e = json!({
                "author": author_obj,
                "color": if paused { 0xF1C40Fu32 } else { 0x2B2D31u32 },
                "description": format!("💿 [`{}`]({})", t.title.replace('`', "'"), t.webpage_url),
                "fields": [
                    {
                        "name": "👤 Requested By",
                        "value": req_display,
                        "inline": true
                    },
                    {
                        "name": "⏱️ Music Duration",
                        "value": format!("`{dur}`"),
                        "inline": true
                    },
                    {
                        "name": "🎤 Music Author",
                        "value": format!("`{}`", t.author.replace('`', "'")),
                        "inline": true
                    }
                ],
                "footer": { "text": footer_text }
            });
            (e, t.thumbnail)
        }
        None => {
            let e = json!({
                "author": author_obj,
                "color": 0x2B2D31u32,
                "description": "💿 *Tidak ada lagu yang sedang diputar.*\nPakai `/play <judul / link YouTube / YT Music / Spotify>` untuk mulai memutar musik!",
                "footer": {
                    "text": format!(
                        "Vol: {vol}% • Loop: {loop_label} • AutoPlay: {} • Antrean: {queue_len} • Node: {node_label}",
                        if autoplay { "On" } else { "Off" }
                    )
                }
            });
            (e, None)
        }
    };

    if let Some(url) = thumb {
        embed["thumbnail"] = json!({ "url": url });
    }

    let loop_style = if loop_mode > 0 { 1 } else { 2 };
    let autoplay_style = if autoplay { 3 } else { 2 };

    json!({
        "embeds": [embed],
        "components": [
            {
                "type": 1,
                "components": [
                    {
                        "type": 2,
                        "style": 2,
                        "label": "🔉 Down",
                        "custom_id": "mp:vol_down"
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": "⏮️ Back",
                        "custom_id": "mp:back",
                        "disabled": !has_history && !has_music
                    },
                    {
                        "type": 2,
                        "style": if paused { 3 } else { 2 },
                        "label": if paused { "▶️ Resume" } else { "⏸️ Pause" },
                        "custom_id": "mp:pause",
                        "disabled": !has_music
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": "⏭️ Skip",
                        "custom_id": "mp:skip",
                        "disabled": !has_music
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": "🔊 Up",
                        "custom_id": "mp:vol_up"
                    }
                ]
            },
            {
                "type": 1,
                "components": [
                    {
                        "type": 2,
                        "style": 2,
                        "label": "🔀 Shuffle",
                        "custom_id": "mp:shuffle",
                        "disabled": queue_len < 2
                    },
                    {
                        "type": 2,
                        "style": loop_style,
                        "label": format!("🔁 Loop: {loop_label}"),
                        "custom_id": "mp:loop"
                    },
                    {
                        "type": 2,
                        "style": 4,
                        "label": "⏹️ Stop",
                        "custom_id": "mp:stop",
                        "disabled": !has_music && queue_len == 0
                    },
                    {
                        "type": 2,
                        "style": autoplay_style,
                        "label": if autoplay { "♾️ AutoPlay: On" } else { "♾️ AutoPlay" },
                        "custom_id": "mp:autoplay"
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": format!("📜 Playlist ({queue_len})"),
                        "custom_id": "mp:queue"
                    }
                ]
            }
        ]
    })
}

pub async fn sync_music_panel(http: &Client, state: &Arc<AppState>) {
    let Some((ch_id, msg_id)) = state.music_panel_target() else {
        return;
    };
    let url = format!("{DISCORD_API}/channels/{ch_id}/messages/{msg_id}");
    let payload = build_music_panel(state);
    let _ = http
        .patch(&url)
        .header("Authorization", format!("Bot {}", state.config.token))
        .json(&payload)
        .send()
        .await;
}

pub fn build_voice_panel(state: &AppState) -> Value {
    let channel_opt = state.channel_id();
    let muted = state.is_muted();
    let deafened = state.is_deafened();
    let paused = state.is_paused();
    let has_target = state.target().is_some();
    let uptime = format_duration(state.uptime_secs());
    let ping_str = state
        .ping_ms()
        .map(|ms| format!("`{ms} ms`"))
        .unwrap_or_else(|| "`...`".to_string());

    let now_playing = state.current_track();
    let queue_len = state.queue_snapshot().len();
    let music_paused = state.is_music_paused();
    let has_music = now_playing.is_some();

    let (status_label, color, detail) = match state.get_status() {
        VoiceStatus::Idle => (
            "⚪ Standby (Belum Pilih Channel)".to_string(),
            0x5865F2u32,
            "Pilih voice channel di dropdown bawah atau tag `@Bot #nama-voice`!".to_string(),
        ),
        VoiceStatus::Connected {
            endpoint,
            dave_version,
        } => (
            "🟢 Connected (Always-On)".to_string(),
            0x2ECC71u32,
            format!("DAVE v{dave_version} • `{endpoint}`"),
        ),
        VoiceStatus::Connecting => (
            "🟡 Connecting...".to_string(),
            0xF1C40Fu32,
            "Menghubungkan ke Voice Gateway...".to_string(),
        ),
        VoiceStatus::Paused => (
            "⏸️ Paused (Left Voice)".to_string(),
            0x95A5A6u32,
            "Auto-rejoin dijeda sementara".to_string(),
        ),
        VoiceStatus::Disconnected { reason } => (
            "🔴 Disconnected (Auto-Reconnecting)".to_string(),
            0xE74C3Cu32,
            reason,
        ),
    };

    let channel_display = channel_opt
        .map(|id| format!("<#{id}>"))
        .unwrap_or_else(|| "*Belum dipilih*".to_string());

    let audio_label = format!(
        "{} • {}",
        if muted { "🔇 Muted" } else { "🎙️ Unmuted" },
        if deafened { "🎧 Deafened" } else { "🔊 Undeafened" }
    );

    let music_display = match now_playing {
        Some(t) => {
            let icon = if music_paused { "⏸️" } else { "🎵" };
            let dur = format_track_duration(t.duration_secs);
            if queue_len > 0 {
                format!(
                    "{icon} [{}]({}) `({dur})` • +{queue_len} antrean",
                    t.title, t.webpage_url
                )
            } else {
                format!("{icon} [{}]({}) `({dur})`", t.title, t.webpage_url)
            }
        }
        None => "*Tidak ada musik — pakai `/play <judul>` atau `@Bot play <judul>`*".to_string(),
    };

    let join_label = if paused || !has_target {
        "▶️ Join"
    } else {
        "🔄 Reconnect"
    };
    let join_style = if paused || !has_target { 3 } else { 1 };

    json!({
        "embeds": [
            {
                "title": "🎧 Always-On Voice & Music Panel",
                "color": color,
                "fields": [
                    { "name": "Status", "value": status_label, "inline": true },
                    { "name": "Voice Channel", "value": channel_display, "inline": true },
                    { "name": "Audio State", "value": audio_label, "inline": true },
                    { "name": "Uptime", "value": format!("`{uptime}`"), "inline": true },
                    { "name": "Ping", "value": ping_str, "inline": true },
                    { "name": "Now Playing", "value": music_display, "inline": false },
                    { "name": "Detail", "value": detail, "inline": false }
                ],
                "footer": {
                    "text": "Pakai /play <judul>, /skip, /stop, /queue atau @Bot #nama-voice"
                }
            }
        ],
        "components": [
            {
                "type": 1,
                "components": [
                    {
                        "type": 2,
                        "style": join_style,
                        "label": join_label,
                        "custom_id": "voice:join",
                        "disabled": !has_target
                    },
                    {
                        "type": 2,
                        "style": 4,
                        "label": "⏹️ Leave",
                        "custom_id": "voice:leave",
                        "disabled": paused || !has_target
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": if muted { "🎙️ Unmute" } else { "🔇 Mute" },
                        "custom_id": "voice:mute"
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": if deafened { "🔊 Undeafen" } else { "🎧 Deafen" },
                        "custom_id": "voice:deaf"
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": "🔃 Refresh",
                        "custom_id": "voice:refresh"
                    }
                ]
            },
            {
                "type": 1,
                "components": [
                    {
                        "type": 2,
                        "style": 2,
                        "label": if music_paused { "▶️ Resume Musik" } else { "⏸️ Pause Musik" },
                        "custom_id": "music:pause",
                        "disabled": !has_music
                    },
                    {
                        "type": 2,
                        "style": 1,
                        "label": "⏭️ Skip",
                        "custom_id": "music:skip",
                        "disabled": !has_music
                    },
                    {
                        "type": 2,
                        "style": 4,
                        "label": "⏹️ Stop Musik",
                        "custom_id": "music:stop",
                        "disabled": !has_music && queue_len == 0
                    }
                ]
            },
            {
                "type": 1,
                "components": [
                    {
                        "type": 8,
                        "custom_id": "voice:channel",
                        "placeholder": "Pilih voice channel untuk join / pindah...",
                        "channel_types": [2, 13],
                        "min_values": 1,
                        "max_values": 1
                    }
                ]
            }
        ]
    })
}
