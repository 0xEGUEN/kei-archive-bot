use std::sync::Arc;

use reqwest::Client;
use serde_json::{json, Value};

use crate::{
    discord::{panels_extra::build_progress_bar, rest::DISCORD_API},
    state::{format_track_duration, AppState},
};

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

    let desc: String = desc.chars().take(4000).collect();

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
            let progress = build_progress_bar(state.current_position_ms(), t.duration_secs);
            let status_note = if paused { "⏸️ Paused • " } else { "" };
            let footer_text = format!(
                "{status_note}Vol: {vol}% • Loop: {loop_label} • AutoPlay: {} • Antrean: {queue_len} • Node: {node_label}",
                if autoplay { "On" } else { "Off" }
            );

            let e = json!({
                "author": author_obj,
                "color": if paused { 0xF1C40Fu32 } else { 0x2B2D31u32 },
                "description": format!("💿 [`{}`]({})\n{progress}", t.title.replace('`', "'"), t.webpage_url),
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
            },
            {
                "type": 1,
                "components": [
                    {
                        "type": 2,
                        "style": 2,
                        "label": "⏪ -15s",
                        "custom_id": "mp:seek_back",
                        "disabled": !has_music
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": "⏩ +15s",
                        "custom_id": "mp:seek_fwd",
                        "disabled": !has_music
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": "🎤 Lyrics",
                        "custom_id": "mp:lyrics",
                        "disabled": !has_music
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": "💾 Save",
                        "custom_id": "pl:save_modal",
                        "disabled": !has_music && queue_len == 0
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": "📖 Menu",
                        "custom_id": "menu:page:0"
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
    if let Ok(Ok(resp)) = tokio::time::timeout(
        std::time::Duration::from_secs(4),
        http.patch(&url)
            .header("Authorization", format!("Bot {}", state.config.token))
            .json(&payload)
            .send(),
    )
    .await
    {
        if matches!(resp.status().as_u16(), 403 | 404) {
            state.set_music_panel_target(0, 0);
        }
    }
}
