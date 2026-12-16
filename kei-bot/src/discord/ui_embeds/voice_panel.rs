use serde_json::{json, Value};

use super::bot_author;
use crate::{
    discord::panels_extra::build_progress_bar,
    state::{format_duration, AppState, VoiceStatus},
};

pub fn build_leave_reply(state: &AppState, prev_channel: Option<u64>, was_active: bool) -> Value {
    let bot_name = state
        .bot_username
        .read()
        .map(|s| s.clone())
        .unwrap_or_else(|_| "Bot".to_string());
    let has_target = state.target().is_some();

    let (title, color, desc) = if was_active {
        let ch_text = prev_channel
            .map(|id| format!("<#{id}>"))
            .unwrap_or_else(|| "voice channel".to_string());
        (
            "👋 Keluar dari Voice Channel",
            0x95A5A6u32,
            format!(
                "Bot telah keluar dari {ch_text} dan musik dihentikan *(mode Always-On dijeda)*.\nPakai **`/voice`**, **`@{bot_name} join`**, atau **`@{bot_name} #nama-voice`** kapan saja untuk masuk lagi."
            ),
        )
    } else {
        (
            "⚪ Sudah di Luar Voice Channel",
            0x95A5A6u32,
            format!(
                "Bot memang sedang tidak berada di voice channel.\nPakai **`/voice`**, **`@{bot_name} join`**, atau **`@{bot_name} #nama-voice`** untuk masuk ke voice channel."
            ),
        )
    };

    json!({
        "embeds": [{
            "author": bot_author(state, "VOICE STATUS"),
            "title": title,
            "color": color,
            "description": desc
        }],
        "components": [{
            "type": 1,
            "components": [
                {
                    "type": 2,
                    "style": 3,
                    "label": "▶️ Join Kembali",
                    "custom_id": "voice:join",
                    "disabled": !has_target
                },
                {
                    "type": 2,
                    "style": 2,
                    "label": "🎛️ Voice Panel",
                    "custom_id": "voice:refresh"
                },
                {
                    "type": 2,
                    "style": 2,
                    "label": "📖 Menu",
                    "custom_id": "menu:page:0"
                }
            ]
        }]
    })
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
    let mode_label = if state.auto_leave_empty() {
        "Auto-Leave"
    } else {
        "24/7 Always-On"
    };

    let now_playing = state.current_track();
    let queue_len = state.queue_snapshot().len();
    let music_paused = state.is_music_paused();
    let has_music = now_playing.is_some();

    let (status_label, color, detail) = match state.get_status() {
        VoiceStatus::Idle => (
            "⚪ Standby".to_string(),
            0x5865F2u32,
            "Pilih voice channel di dropdown bawah atau tag `@Bot #nama-voice`!".to_string(),
        ),
        VoiceStatus::Connected {
            endpoint,
            dave_version,
        } => (
            "🟢 Connected".to_string(),
            0x2ECC71u32,
            format!("DAVE v{dave_version} • `{endpoint}`"),
        ),
        VoiceStatus::Connecting => (
            "🟡 Connecting...".to_string(),
            0xF1C40Fu32,
            "Menghubungkan ke Voice Gateway...".to_string(),
        ),
        VoiceStatus::Paused => (
            "⏸️ Paused".to_string(),
            0x95A5A6u32,
            "Auto-rejoin dijeda sementara".to_string(),
        ),
        VoiceStatus::Disconnected { reason } => (
            "🔴 Reconnecting".to_string(),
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
            let bar = build_progress_bar(state.current_position_ms(), t.duration_secs);
            let extra = if queue_len > 0 {
                format!(" *(+{queue_len} antrean)*")
            } else {
                String::new()
            };
            format!(
                "{icon} **[{}]({})**{extra}\n{bar}",
                t.title.replace(['[', ']'], ""),
                t.webpage_url
            )
        }
        None => "*Tidak ada musik — pakai `/play <judul>` atau `@Bot play <judul>`*".to_string(),
    };

    let music_display: String = music_display.chars().take(1000).collect();
    let detail: String = if detail.trim().is_empty() {
        "-".to_string()
    } else {
        detail.chars().take(1000).collect()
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
                "author": bot_author(state, "ALWAYS-ON VOICE & MUSIC"),
                "title": "🎧 Kontrol Voice Channel",
                "color": color,
                "fields": [
                    { "name": "📡 Status", "value": status_label, "inline": true },
                    { "name": "🔊 Channel", "value": channel_display, "inline": true },
                    { "name": "♾️ Mode", "value": format!("`{mode_label}`"), "inline": true },
                    { "name": "🎙️ Audio State", "value": audio_label, "inline": true },
                    { "name": "⏱️ Uptime & Ping", "value": format!("`{uptime}` • {ping_str}"), "inline": true },
                    { "name": "🔊 Volume", "value": format!("`{}%`", state.volume_percent()), "inline": true },
                    { "name": "🎶 Sedang Diputar", "value": music_display, "inline": false },
                    { "name": "🛰️ Koneksi", "value": detail, "inline": false }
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
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": "🗣️ Voice AI (Dev)",
                        "custom_id": "ai:voice_panel"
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
