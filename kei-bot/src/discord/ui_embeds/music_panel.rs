use std::sync::Arc;

use reqwest::Client;
use serde_json::{json, Value};

use super::bot_author;
use crate::{
    admin_tools::format_filter_label,
    discord::{
        panels_extra::build_progress_bar,
        rest::{patch_channel_message_with_file, DISCORD_API},
    },
    music,
    state::{format_track_duration, AppState, Track},
};

pub fn clean_music_title(raw: &str) -> String {
    const NOISE_GROUPS: &[&str] = &[
        "(official music video)",
        "(official video)",
        "(official audio)",
        "(official lyric video)",
        "(official lyrics video)",
        "(official visualizer)",
        "(official mv)",
        "(music video)",
        "(lyric video)",
        "(lyrics video)",
        "(lyrics)",
        "(lyric)",
        "(audio)",
        "(video)",
        "(visualizer)",
        "(hd)",
        "(4k)",
        "[official music video]",
        "[official video]",
        "[official audio]",
        "[official lyric video]",
        "[official mv]",
        "[music video]",
        "[lyric video]",
        "[lyrics]",
        "[audio]",
        "[mv]",
        "[hd]",
        "[4k]",
    ];
    let mut out = raw.to_string();
    let mut changed = true;
    while changed {
        changed = false;
        let lower = out.to_ascii_lowercase();
        for pat in NOISE_GROUPS {
            if let Some(idx) = lower.find(pat) {
                let end = idx + pat.len();
                out.replace_range(idx..end, " ");
                changed = true;
                break;
            }
        }
    }
    let cleaned = out
        .replace(['[', ']'], "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let cleaned = cleaned.trim_matches(|c: char| c == '-' || c == '|' || c.is_whitespace());
    if cleaned.is_empty() {
        raw.replace(['[', ']'], "").trim().to_string()
    } else {
        cleaned.to_string()
    }
}

fn source_badge_and_color(url: &str, paused: bool) -> (&'static str, u32) {
    let low = url.to_ascii_lowercase();
    let (badge, accent) = if low.contains("music.youtube.com") {
        ("🟥 YT Music", 0xFF0033u32)
    } else if low.contains("youtube.com") || low.contains("youtu.be") {
        ("🔴 YouTube", 0xFF0033u32)
    } else if low.contains("spotify.com") {
        ("🟢 Spotify", 0x1DB954u32)
    } else if low.contains("soundcloud.com") {
        ("🟠 SoundCloud", 0xFF5500u32)
    } else if low.contains("deezer.com") {
        ("🟣 Deezer", 0xA238FFu32)
    } else {
        ("🎵 Stream", 0x5865F2u32)
    };
    (badge, if paused { 0xF1C40Fu32 } else { accent })
}

pub fn build_queue_embed(state: &AppState) -> Value {
    let now = state.current_track();
    let queue = state.queue_snapshot();
    let paused = state.is_music_paused();
    let loop_label = state.loop_mode_label();
    let autoplay = if state.is_autoplay() { "On" } else { "Off" };

    let mut desc = String::new();
    match now {
        Some(t) => {
            let icon = if paused { "⏸️" } else { "🎶" };
            let progress = build_progress_bar(state.current_position_ms(), t.duration_secs);
            desc.push_str(&format!(
                "**Sedang Diputar:**\n{icon} **[{}]({})** — *{}*\n{progress}\n\n",
                t.title.replace(['[', ']'], ""),
                t.webpage_url,
                t.author
            ));
        }
        None => {
            desc.push_str("**Sedang Diputar:** *Tidak ada musik*\n\n");
        }
    }

    let total_queue_secs: u64 = queue.iter().filter_map(|t| t.duration_secs).sum();
    if queue.is_empty() {
        desc.push_str("**Antrean:** *Kosong*");
    } else {
        let total_badge = if total_queue_secs > 0 {
            format!(" • Total `{}`", format_track_duration(Some(total_queue_secs)))
        } else {
            String::new()
        };
        desc.push_str(&format!("**Antrean ({} lagu{total_badge}):**\n", queue.len()));
        for (i, t) in queue.iter().take(10).enumerate() {
            let dur = format_track_duration(t.duration_secs);
            desc.push_str(&format!(
                "`{:>2}.` [{}]({}) `({dur})` — {}\n",
                i + 1,
                t.title.replace(['[', ']'], ""),
                t.webpage_url,
                t.requested_by
            ));
        }
        if queue.len() > 10 {
            desc.push_str(&format!("\n*...dan {} lagu lainnya*", queue.len() - 10));
        }
    }

    let desc: String = desc.chars().take(4000).collect();

    json!({
        "embeds": [
            {
                "author": bot_author(state, "ANTREAN MUSIK"),
                "title": "📜 Daftar Antrean",
                "color": 0x5865F2u32,
                "description": desc,
                "footer": { "text": format!("Loop: {loop_label} • AutoPlay: {autoplay} • Vol: {}%", state.volume_percent()) }
            }
        ]
    })
}

pub fn track_card_key(t: &Track) -> String {
    format!("{}|{}", t.webpage_url, t.title)
}

pub fn build_music_panel(state: &AppState) -> Value {
    let has_card = match (state.music_panel_target(), state.current_track()) {
        (Some((_, mid)), Some(t)) => state.music_panel_has_card_for(mid, &track_card_key(&t)),
        _ => false,
    };
    build_music_panel_inner(state, has_card)
}

pub fn build_music_panel_with_card_ref(state: &AppState) -> Value {
    build_music_panel_inner(state, state.current_track().is_some())
}

fn build_music_panel_inner(state: &AppState, with_card_image: bool) -> Value {
    let now = state.current_track();
    let queue = state.queue_snapshot();
    let queue_len = queue.len();
    let has_history = state.has_history();
    let paused = state.is_music_paused();
    let loop_mode = state.loop_mode();
    let loop_label = state.loop_mode_label();
    let autoplay = state.is_autoplay();
    let vol = state.volume_percent();
    let filter = state.audio_filter();
    let filter_label = format_filter_label(&filter);
    let node_label = state
        .active_lavalink()
        .map(|s| s.name)
        .unwrap_or_else(|| "connecting".to_string());

    let has_music = now.is_some();
    let author_label = if paused {
        "⏸️ MUSIK DIJEDA"
    } else if has_music {
        "🎶 SEDANG DIPUTAR"
    } else {
        "🎵 MUSIC PANEL"
    };
    let author_obj = bot_author(state, author_label);

    let (mut embed, thumb) = match now {
        Some(t) => {
            let req_display = match t.requested_by_id {
                Some(uid) => format!("<@{uid}>"),
                None => format!("`{}`", t.requested_by),
            };
            let dur = format_track_duration(t.duration_secs);
            let progress = build_progress_bar(state.current_position_ms(), t.duration_secs);
            let clean_title = clean_music_title(&t.title);
            let (source_badge, embed_color) = source_badge_and_color(&t.webpage_url, paused);

            let mut tech_badges = vec![
                "`🎧 OPUS • 48kHz`".to_string(),
                format!("`{source_badge}`"),
                format!("`🔊 {vol}%`"),
            ];
            if loop_mode != 0 {
                tech_badges.push(format!("`🔁 {loop_label}`"));
            }
            if autoplay {
                tech_badges.push("`♾️ AutoPlay`".to_string());
            }
            if filter != "off" {
                tech_badges.push(format!("`🎛️ {filter_label}`"));
            }

            let status_note = if paused { "⏸️ Dijeda • " } else { "" };
            let footer_text = format!(
                "{status_note}Durasi: {dur} • Antrean: {queue_len} lagu • Node: {node_label}"
            );

            let mut fields = vec![
                json!({
                    "name": "🎤 Artis / Channel",
                    "value": format!("`{}`", t.author.replace('`', "'")),
                    "inline": true
                }),
                json!({
                    "name": "👤 Diminta oleh",
                    "value": req_display,
                    "inline": true
                }),
            ];

            if queue.is_empty() {
                fields.push(json!({
                    "name": "⏭️ Up Next",
                    "value": "✨ *Antrean kosong — ketik `/play <judul>` atau aktifkan `♾️ AutoPlay`!*",
                    "inline": false
                }));
            } else {
                let mut lines: Vec<String> = queue
                    .iter()
                    .take(3)
                    .enumerate()
                    .map(|(i, nxt)| {
                        let ndur = format_track_duration(nxt.duration_secs);
                        let ntitle = clean_music_title(&nxt.title);
                        let nreq = match nxt.requested_by_id {
                            Some(uid) => format!("<@{uid}>"),
                            None => nxt.requested_by.clone(),
                        };
                        format!(
                            "`{}.` [{}]({}) `({ndur})` — {nreq}",
                            i + 1,
                            ntitle,
                            nxt.webpage_url
                        )
                    })
                    .collect();
                if queue_len > 3 {
                    lines.push(format!("*...dan {} lagu lainnya*", queue_len - 3));
                }
                let mut up_next_val = lines.join("\n");
                if up_next_val.chars().count() > 1020 {
                    up_next_val = up_next_val.chars().take(1017).collect::<String>() + "...";
                }
                fields.push(json!({
                    "name": format!("⏭️ Up Next ({queue_len} antrean)"),
                    "value": up_next_val,
                    "inline": false
                }));
            }

            let e = json!({
                "author": author_obj,
                "color": embed_color,
                "description": format!(
                    "### 💿 [{clean_title}]({})\n{progress}\n{}",
                    t.webpage_url,
                    tech_badges.join(" ")
                ),
                "fields": fields,
                "footer": { "text": footer_text }
            });
            (e, t.thumbnail)
        }
        None => {
            let e = json!({
                "author": author_obj,
                "color": 0x2B2D31u32,
                "description": "💿 *Tidak ada lagu yang sedang diputar.*\nPakai `/play <judul / link>` atau `@Bot play <judul>` untuk mulai memutar musik!",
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

    if with_card_image && has_music {
        embed["image"] = json!({ "url": "attachment://card.png" });
    } else if let Some(url) = thumb {
        embed["thumbnail"] = json!({ "url": url });
    }

    let loop_style = if loop_mode > 0 { 1 } else { 2 };
    let autoplay_style = if autoplay { 3 } else { 2 };

    let filter_presets: [(&str, &str, &str); 8] = [
        ("off", "Normal (Off)", "Suara standar tanpa efek"),
        ("bassboost", "Bassboost", "Tambahan bass lebih dalam"),
        ("nightcore", "Nightcore", "Tempo & pitch lebih cepat"),
        ("slowed", "Slowed", "Tempo lebih lambat & santai"),
        ("vaporwave", "Vaporwave", "Vibe retro chill"),
        ("8d", "8D Audio", "Efek suara berputar 360°"),
        ("karaoke", "Karaoke", "Kecilkan vokal lagu"),
        ("tremolo", "Tremolo", "Efek getar ritmis"),
    ];
    let filter_options: Vec<Value> = filter_presets
        .iter()
        .map(|(val, label, desc)| {
            json!({
                "label": format!("🎛️ {label}"),
                "value": val,
                "description": desc,
                "default": filter == *val
            })
        })
        .collect();

    let mut components = vec![
        json!({
            "type": 1,
            "components": [
                {
                    "type": 2,
                    "style": 2,
                    "label": "🔉 -10%",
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
                    "style": if paused { 3 } else { 1 },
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
                    "label": "🔊 +10%",
                    "custom_id": "mp:vol_up"
                }
            ]
        }),
        json!({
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
                    "label": format!("📜 Antrean ({queue_len})"),
                    "custom_id": "mp:queue"
                }
            ]
        }),
        json!({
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
                    "label": "🎤 Lirik",
                    "custom_id": "mp:lyrics",
                    "disabled": !has_music
                },
                {
                    "type": 2,
                    "style": 2,
                    "label": "❤️ Simpan",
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
        }),
        json!({
            "type": 1,
            "components": [{
                "type": 3,
                "custom_id": "mp:filter",
                "placeholder": format!("🎛️ Quick Filter / Equalizer: {filter_label}"),
                "options": filter_options
            }]
        }),
    ];

    if !queue.is_empty() {
        let jump_options: Vec<Value> = queue
            .iter()
            .take(25)
            .enumerate()
            .map(|(idx, nxt)| {
                let ntitle = clean_music_title(&nxt.title);
                let ndur = format_track_duration(nxt.duration_secs);
                let label: String = format!("{}. {ntitle}", idx + 1).chars().take(100).collect();
                let desc: String = format!("{ndur} • {} — oleh {}", nxt.author, nxt.requested_by)
                    .chars()
                    .take(100)
                    .collect();
                json!({
                    "label": label,
                    "value": idx.to_string(),
                    "description": desc
                })
            })
            .collect();
        components.push(json!({
            "type": 1,
            "components": [{
                "type": 3,
                "custom_id": "mp:jump",
                "placeholder": format!("⏭️ Loncat ke lagu di antrean ({queue_len} lagu)..."),
                "options": jump_options
            }]
        }));
    }

    json!({
        "embeds": [embed],
        "components": components
    })
}

async fn sync_music_panel_json_only(
    http: &Client,
    state: &Arc<AppState>,
    ch_id: u64,
    msg_id: u64,
) {
    let url = format!("{DISCORD_API}/channels/{ch_id}/messages/{msg_id}");
    let mut payload = build_music_panel(state);
    if state.current_track().is_none() {
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("attachments".to_string(), json!([]));
        }
        state.set_music_panel_card_uploaded(msg_id, None);
    }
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

pub async fn sync_music_panel(http: &Client, state: &Arc<AppState>) {
    let Some((ch_id, msg_id)) = state.music_panel_target() else {
        return;
    };
    if let Some(t) = state.current_track() {
        let key = track_card_key(&t);
        if !state.music_panel_has_card_for(msg_id, &key) {
            sync_music_panel_with_card(http, state).await;
            return;
        }
    }
    sync_music_panel_json_only(http, state, ch_id, msg_id).await;
}

pub async fn sync_music_panel_with_card(http: &Client, state: &Arc<AppState>) {
    let Some((ch_id, msg_id)) = state.music_panel_target() else {
        return;
    };
    let Some(t) = state.current_track() else {
        sync_music_panel_json_only(http, state, ch_id, msg_id).await;
        return;
    };
    let expected_key = track_card_key(&t);
    let Some(png_bytes) = music::card::build_or_get_music_card_png(state).await else {
        sync_music_panel_json_only(http, state, ch_id, msg_id).await;
        return;
    };
    // Re-check that the active track did not change while rendering the card
    let still_same_track = state
        .current_track()
        .is_some_and(|cur| track_card_key(&cur) == expected_key);
    if !still_same_track {
        return;
    }

    let payload = build_music_panel_with_card_ref(state);
    match patch_channel_message_with_file(http, state, ch_id, msg_id, payload, "card.png", png_bytes).await {
        Ok(()) => {
            state.set_music_panel_card_uploaded(msg_id, Some(expected_key));
        }
        Err(403 | 404) => {
            state.set_music_panel_target(0, 0);
        }
        Err(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::clean_music_title;

    #[test]
    fn cleans_noisy_video_tags_safely() {
        assert_eq!(
            clean_music_title("Stromae - papaoutai (Official Video)"),
            "Stromae - papaoutai"
        );
        assert_eq!(
            clean_music_title("Yorushika [MV] - Say It (Official Audio) [4K]"),
            "Yorushika - Say It"
        );
    }
}
