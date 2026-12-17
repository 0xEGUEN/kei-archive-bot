use std::time::Instant;

use serde_json::{json, Value};

use crate::{
    dashboard::routes::build_invite_url,
    discord::ui_embeds::bot_author,
    music::lyrics::LyricsResult,
    state::{
        format_duration, format_mm_ss, format_track_duration, AppState, SleepTimerAction, Track,
        VoiceStatus,
    },
};

pub fn build_progress_bar(pos_ms: u64, duration_secs: Option<u64>) -> String {
    const WAVE: [char; 16] = [
        '▂', '▄', '▆', '█', '▅', '▇', '▃', '▆', '█', '▄', '▇', '▅', '▃', '▆', '▄', '▂',
    ];
    let pos_secs = pos_ms / 1000;
    let Some(dur) = duration_secs.filter(|&d| d > 0) else {
        return format!("`{}` `▂▄▆█▅▇▃▆█▄▇▅` 🔴 `LIVE`", format_mm_ss(pos_secs));
    };
    let clamped_pos = pos_secs.min(dur);
    let slots = WAVE.len();
    let ratio = (clamped_pos as f64 / dur as f64).clamp(0.0, 1.0);
    let pct = (ratio * 100.0).round() as u64;
    let marker = ((ratio * (slots - 1) as f64).round() as usize).min(slots - 1);
    let mut bar = String::with_capacity(slots * 4);
    for (i, ch) in WAVE.iter().enumerate() {
        if i == marker {
            bar.push('🔘');
        } else if i < marker {
            bar.push(*ch);
        } else {
            bar.push('▁');
        }
    }
    format!(
        "`{}` `{}` `{}` · `{pct}%`",
        format_mm_ss(clamped_pos),
        bar,
        format_mm_ss(dur)
    )
}

pub fn build_search_panel(search_id: u64, query: &str, tracks: &[Track]) -> Value {
    let safe_query: String = query.chars().take(120).collect();
    let mut desc = format!("Hasil pencarian untuk **`{safe_query}`** — pilih lagu di dropdown bawah:\n\n");
    let mut options = Vec::new();

    for (idx, t) in tracks.iter().take(5).enumerate() {
        let dur = format_track_duration(t.duration_secs);
        let safe_title: String = t.title.replace(['[', ']'], "").chars().take(120).collect();
        let safe_author: String = t.author.chars().take(80).collect();
        desc.push_str(&format!(
            "`{}.` [{}]({}) — *{}* `({dur})`\n",
            idx + 1,
            safe_title,
            t.webpage_url,
            safe_author
        ));

        let label = format!("{}. {}", idx + 1, t.title)
            .chars()
            .take(98)
            .collect::<String>();
        let opt_desc = format!("{} • {}", t.author, dur)
            .chars()
            .take(98)
            .collect::<String>();

        options.push(json!({
            "label": label,
            "value": idx.to_string(),
            "description": opt_desc
        }));
    }
    let desc: String = desc.chars().take(3950).collect();

    json!({
        "embeds": [{
            "title": "🔎 Pilih Lagu dari Hasil Pencarian",
            "color": 0x5865F2u32,
            "description": desc,
            "footer": { "text": "Pilih salah satu lagu di menu bawah untuk langsung memutar / masuk antrean" }
        }],
        "components": [{
            "type": 1,
            "components": [{
                "type": 3,
                "custom_id": format!("search:pick:{search_id}"),
                "placeholder": "Pilih lagu yang ingin diputar...",
                "options": options
            }]
        }]
    })
}

pub fn build_lyrics_panel(lyrics_id: u64, res: &LyricsResult, raw_page: usize) -> Value {
    let total = res.pages.len().max(1);
    let page = raw_page.min(total - 1);
    let body = res
        .pages
        .get(page)
        .map(String::as_str)
        .unwrap_or("*Lirik kosong.*");
    let prev_page = page.saturating_sub(1);
    let next_page = (page + 1).min(total - 1);
    let is_first = page == 0;
    let is_last = page + 1 >= total;

    let mut components = Vec::new();
    if total > 1 {
        components.push(json!({
            "type": 1,
            "components": [
                {
                    "type": 2,
                    "style": 1,
                    "label": "◀️ Prev",
                    "custom_id": format!("lyrics:prev:{lyrics_id}:{prev_page}"),
                    "disabled": is_first
                },
                {
                    "type": 2,
                    "style": 2,
                    "label": format!("📄 {}/{total}", page + 1),
                    "custom_id": "lyrics:noop",
                    "disabled": true
                },
                {
                    "type": 2,
                    "style": 1,
                    "label": "Next ▶️",
                    "custom_id": format!("lyrics:next:{lyrics_id}:{next_page}"),
                    "disabled": is_last
                }
            ]
        }));
    }

    let lyrics_title: String = format!("🎤 Lirik: {} — {}", res.title, res.artist)
        .chars()
        .take(250)
        .collect();
    let lyrics_body: String = body.chars().take(4000).collect();

    json!({
        "embeds": [{
            "title": lyrics_title,
            "color": 0x9B59B6u32,
            "description": lyrics_body,
            "footer": { "text": format!("Halaman {}/{total} • Sumber: LRCLIB", page + 1) }
        }],
        "components": components
    })
}

pub fn build_save_playlist_modal() -> Value {
    json!({
        "type": 9,
        "data": {
            "custom_id": "pl:save_submit",
            "title": "Simpan Playlist Favorit",
            "components": [{
                "type": 1,
                "components": [{
                    "type": 4,
                    "custom_id": "name",
                    "label": "Nama Playlist",
                    "style": 1,
                    "required": true,
                    "placeholder": "contoh: nightcore-favorit atau chill-malam"
                }]
            }]
        }
    })
}

pub fn build_playlist_panel(state: &AppState) -> Value {
    let playlists = state.list_playlists();
    let has_current = state.current_track().is_some() || !state.queue_snapshot().is_empty();

    let desc = if playlists.is_empty() {
        "Belum ada playlist tersimpan.\nPutar beberapa lagu lalu klik **`💾 Simpan Antrean`** atau ketik `/playlist action:save name:favorit`!".to_string()
    } else {
        let mut s = format!("Total **{} playlist** tersimpan permanen di bot:\n\n", playlists.len());
        for (i, pl) in playlists.iter().take(15).enumerate() {
            let preview = pl
                .tracks
                .first()
                .map(|t| t.title.as_str())
                .unwrap_or("-");
            s.push_str(&format!(
                "`{}.` **{}** — `{} lagu` *(oleh {})*\n> 💿 {}\n",
                i + 1,
                pl.name,
                pl.tracks.len(),
                pl.saved_by,
                preview.chars().take(55).collect::<String>()
            ));
        }
        s
    };

    let mut components = vec![json!({
        "type": 1,
        "components": [
            {
                "type": 2,
                "style": 3,
                "label": "💾 Simpan Antrean",
                "custom_id": "pl:save_modal",
                "disabled": !has_current
            },
            {
                "type": 2,
                "style": 2,
                "label": "🔃 Refresh",
                "custom_id": "pl:refresh"
            },
            {
                "type": 2,
                "style": 2,
                "label": "🎵 Music Panel",
                "custom_id": "mp:refresh"
            },
            {
                "type": 2,
                "style": 2,
                "label": "📖 Menu",
                "custom_id": "menu:page:0"
            }
        ]
    })];

    if !playlists.is_empty() {
        let load_opts: Vec<Value> = playlists
            .iter()
            .take(25)
            .map(|pl| {
                json!({
                    "label": format!("▶️ {}", pl.name).chars().take(100).collect::<String>(),
                    "value": pl.name,
                    "description": format!("Putar {} lagu (disimpan oleh {})", pl.tracks.len(), pl.saved_by)
                        .chars()
                        .take(100)
                        .collect::<String>()
                })
            })
            .collect();
        components.push(json!({
            "type": 1,
            "components": [{
                "type": 3,
                "custom_id": "pl:load",
                "placeholder": "▶️ Pilih playlist untuk langsung diputar...",
                "options": load_opts
            }]
        }));

        let del_opts: Vec<Value> = playlists
            .iter()
            .take(25)
            .map(|pl| {
                json!({
                    "label": format!("🗑️ Hapus: {}", pl.name).chars().take(100).collect::<String>(),
                    "value": pl.name,
                    "description": format!("{} lagu — hapus permanen", pl.tracks.len())
                })
            })
            .collect();
        components.push(json!({
            "type": 1,
            "components": [{
                "type": 3,
                "custom_id": "pl:delete",
                "placeholder": "🗑️ Hapus playlist tersimpan...",
                "options": del_opts
            }]
        }));
    }

    json!({
        "embeds": [{
            "author": bot_author(state, "SAVED PLAYLISTS"),
            "title": "💾 Daftar Playlist Tersimpan",
            "color": 0x1DB954u32,
            "description": desc,
            "footer": { "text": "Tersimpan permanen di .bin/playlists.json • /playlist save | load | delete" }
        }],
        "components": components
    })
}

pub fn build_timer_panel(state: &AppState) -> Value {
    let active = state.get_sleep_timer();
    let now = Instant::now();

    let (status_val, color, has_timer) = match active {
        Some(t) if t.expires_at > now => {
            let rem = t.expires_at.duration_since(now).as_secs();
            let act_label = match t.action {
                SleepTimerAction::LeaveVoice => "Keluar Voice & Stop Musik",
                SleepTimerAction::StopMusic => "Stop Musik (Tetap di Voice)",
            };
            (
                format!(
                    "🟢 Aktif — sisa **`{}`**\nAksi: **{}** *(diatur oleh {})*",
                    format_duration(rem),
                    act_label,
                    t.set_by
                ),
                0x2ECC71u32,
                true,
            )
        }
        _ => (
            "⚪ Tidak ada Sleep Timer aktif.\nKlik tombol cepat di bawah atau pakai `/timer minutes:45`!".to_string(),
            0x5865F2u32,
            false,
        ),
    };

    json!({
        "embeds": [{
            "author": bot_author(state, "SLEEP TIMER"),
            "title": "⏱️ Pengatur Tidur Otomatis",
            "color": color,
            "description": status_val,
            "footer": { "text": "Otomatis berhenti atau keluar voice saat waktu habis • /timer [menit]" }
        }],
        "components": [
            {
                "type": 1,
                "components": [
                    {
                        "type": 2,
                        "style": 1,
                        "label": "⏱️ 15m Leave",
                        "custom_id": "timer:set:15:leave"
                    },
                    {
                        "type": 2,
                        "style": 1,
                        "label": "⏱️ 30m Leave",
                        "custom_id": "timer:set:30:leave"
                    },
                    {
                        "type": 2,
                        "style": 1,
                        "label": "⏱️ 60m Leave",
                        "custom_id": "timer:set:60:leave"
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": "🔇 30m Stop",
                        "custom_id": "timer:set:30:stop"
                    },
                    {
                        "type": 2,
                        "style": 4,
                        "label": "❌ Batal",
                        "custom_id": "timer:cancel",
                        "disabled": !has_timer
                    }
                ]
            },
            {
                "type": 1,
                "components": [
                    {
                        "type": 2,
                        "style": 2,
                        "label": "🔃 Refresh",
                        "custom_id": "timer:refresh"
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
            }
        ]
    })
}

pub fn build_settings_panel(state: &AppState) -> Value {
    let public = state.is_public_controls();
    let auto_leave = state.auto_leave_empty();
    let dm_enabled = state.is_dm_enabled();
    let vol = state.volume_percent();

    json!({
        "embeds": [{
            "author": bot_author(state, "LIVE SETTINGS"),
            "title": "⚙️ Pengaturan Bot",
            "color": 0xE67E22u32,
            "description": "Ubah perilaku bot secara live tanpa edit `.env` — otomatis tersimpan di `.bin/state.json`.",
            "fields": [
                {
                    "name": "🔓 Kontrol Voice Publik",
                    "value": if public {
                        "🟢 **ON**\nSemua member boleh kontrol voice"
                    } else {
                        "🔒 **OFF**\nKhusus Owner / Admin / Move Members"
                    },
                    "inline": true
                },
                {
                    "name": "🚪 Mode Voice",
                    "value": if auto_leave {
                        "🟡 **Auto-Leave**\nKeluar jika kosong 2 menit"
                    } else {
                        "🟢 **24/7 Always-On**\nStay di voice terus"
                    },
                    "inline": true
                },
                {
                    "name": "💬 Mode Direct Message",
                    "value": if dm_enabled {
                        "🟢 **ON**\nBalas chat & media di DM"
                    } else {
                        "⏸️ **OFF**\nPesan DM diabaikan"
                    },
                    "inline": true
                },
                {
                    "name": "🔊 Volume Default",
                    "value": format!("**`{vol}%`** *(100% passthrough paling jernih di Lavalink)*"),
                    "inline": false
                }
            ],
            "footer": { "text": "Khusus Owner Bot / Server Administrator • /settings" }
        }],
        "components": [
            {
                "type": 1,
                "components": [
                    {
                        "type": 2,
                        "style": if public { 3 } else { 2 },
                        "label": if public { "🔓 Public: ON" } else { "🔒 Public: OFF" },
                        "custom_id": "set:public"
                    },
                    {
                        "type": 2,
                        "style": if auto_leave { 1 } else { 3 },
                        "label": if auto_leave { "🚪 Auto-Leave: ON" } else { "♾️ Mode: 24/7" },
                        "custom_id": "set:autoleave"
                    },
                    {
                        "type": 2,
                        "style": if dm_enabled { 3 } else { 2 },
                        "label": if dm_enabled { "💬 DM: ON" } else { "💬 DM: OFF" },
                        "custom_id": "set:dm"
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": format!("🔊 Vol: {vol}%"),
                        "custom_id": "set:vol"
                    },
                    {
                        "type": 2,
                        "style": 1,
                        "label": "🔄 Sync Commands",
                        "custom_id": "set:resync"
                    }
                ]
            },
            {
                "type": 1,
                "components": [
                    {
                        "type": 2,
                        "style": 2,
                        "label": "🛡️ Admin Panel",
                        "custom_id": "admin:refresh"
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": "🔃 Refresh",
                        "custom_id": "set:refresh"
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": "📊 Info Bot",
                        "custom_id": "info:refresh"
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

pub fn build_info_panel(state: &AppState) -> Value {
    let bot_name = state
        .bot_username
        .read()
        .map(|s| s.clone())
        .unwrap_or_else(|_| "kei".to_string());
    let bot_icon = state.bot_avatar_url.read().ok().and_then(|g| g.clone());
    let gw_ping = state
        .ping_ms()
        .map(|ms| format!("`{ms} ms`"))
        .unwrap_or_else(|| "`...`".to_string());
    let lava_ping = state
        .lavalink_ping_ms()
        .map(|ms| format!("`{ms} ms`"))
        .unwrap_or_else(|| "`-`".to_string());
    let node_name = state
        .active_lavalink()
        .map(|s| format!("`{}`", s.name))
        .unwrap_or_else(|| "*Connecting...*".to_string());
    let uptime = format_duration(state.uptime_secs());
    let guild_count = state.guild_names.read().map(|m| m.len()).unwrap_or(0);
    let playlist_count = state.list_playlists().len();
    let queue_count = state.queue_snapshot().len();
    let voice_mode = if state.auto_leave_empty() {
        "Auto-Leave (2m kosong)"
    } else {
        "24/7 Always-On"
    };
    let voice_status = match state.get_status() {
        VoiceStatus::Connected { dave_version, .. } => format!("🟢 Connected (DAVE v{dave_version})"),
        VoiceStatus::Connecting => "🟡 Connecting...".to_string(),
        VoiceStatus::Paused => "⏸️ Paused / Left".to_string(),
        VoiceStatus::Idle => "⚪ Standby".to_string(),
        VoiceStatus::Disconnected { .. } => "🔴 Reconnecting...".to_string(),
    };
    let now = Instant::now();
    let timer_str = match state.get_sleep_timer() {
        Some(t) if t.expires_at > now => {
            format!(
                "⏱️ `{}`",
                format_duration(t.expires_at.saturating_duration_since(now).as_secs())
            )
        }
        _ => "Off".to_string(),
    };

    let mut author_obj = json!({ "name": format!("{bot_name} • Statistik & Info Bot") });
    if let Some(icon) = bot_icon {
        author_obj["icon_url"] = json!(icon);
    }

    let mut row_btns = Vec::new();
    if let Some(url) = build_invite_url(state) {
        row_btns.push(json!({
            "type": 2,
            "style": 5,
            "label": "➕ Invite Bot",
            "url": url
        }));
    }
    row_btns.push(json!({
        "type": 2,
        "style": 2,
        "label": "🔃 Refresh",
        "custom_id": "info:refresh"
    }));
    row_btns.push(json!({
        "type": 2,
        "style": 2,
        "label": "🌐 Node",
        "custom_id": "node:refresh"
    }));
    row_btns.push(json!({
        "type": 2,
        "style": 2,
        "label": "⚙️ Settings",
        "custom_id": "set:refresh"
    }));
    row_btns.push(json!({
        "type": 2,
        "style": 2,
        "label": "📖 Menu",
        "custom_id": "menu:page:0"
    }));

    json!({
        "embeds": [{
            "author": author_obj,
            "title": "📊 Status & Statistik Bot",
            "color": 0x5865F2u32,
            "fields": [
                { "name": "Gateway Ping", "value": gw_ping, "inline": true },
                { "name": "Lavalink Ping", "value": lava_ping, "inline": true },
                { "name": "Uptime", "value": format!("`{uptime}`"), "inline": true },
                { "name": "Server Aktif", "value": format!("`{guild_count}` server"), "inline": true },
                { "name": "Status Voice", "value": voice_status, "inline": true },
                { "name": "Mode Voice", "value": format!("`{voice_mode}`"), "inline": true },
                { "name": "Node Lavalink", "value": node_name, "inline": true },
                { "name": "Saved Playlists", "value": format!("`{playlist_count}` • Antrean `{queue_count}`"), "inline": true },
                { "name": "Sleep Timer", "value": timer_str, "inline": true }
            ],
            "footer": { "text": "Pure Rust (musl static binary) • Lavalink v4 + DAVE E2EE" }
        }],
        "components": [{
            "type": 1,
            "components": row_btns
        }]
    })
}
