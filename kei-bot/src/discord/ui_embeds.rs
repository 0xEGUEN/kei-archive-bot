use std::sync::Arc;

use reqwest::Client;
use serde_json::{json, Value};

use crate::{
    discord::{panels_extra::build_progress_bar, rest::DISCORD_API},
    music::lavalink,
    state::{format_duration, format_track_duration, AppState, VoiceStatus},
};

pub const MENU_HUB_TOTAL_PAGES: usize = 5;

pub fn build_menu_hub(state: &AppState, raw_page: usize) -> Value {
    let page = raw_page.min(MENU_HUB_TOTAL_PAGES - 1);
    let bot_name = state
        .bot_username
        .read()
        .map(|s| s.clone())
        .unwrap_or_else(|_| "Bot".to_string());
    let bot_icon = state.bot_avatar_url.read().ok().and_then(|g| g.clone());
    let ping_text = state
        .ping_ms()
        .map(|ms| format!("{ms} ms"))
        .unwrap_or_else(|| "...".to_string());
    let uptime = format_duration(state.uptime_secs());
    let voice_ch = state
        .channel_id()
        .map(|id| format!("<#{id}>"))
        .unwrap_or_else(|| "*Belum dipilih*".to_string());
    let node_name = state
        .active_lavalink()
        .map(|s| format!("`{}`", s.name))
        .unwrap_or_else(|| "*Menghubungkan...*".to_string());
    let status_short = match state.get_status() {
        VoiceStatus::Idle => "⚪ Standby".to_string(),
        VoiceStatus::Connected { dave_version, .. } => {
            format!("🟢 Connected (DAVE v{dave_version})")
        }
        VoiceStatus::Connecting => "🟡 Connecting...".to_string(),
        VoiceStatus::Paused => "⏸️ Paused".to_string(),
        VoiceStatus::Disconnected { .. } => "🔴 Reconnecting...".to_string(),
    };

    let mut author_obj = json!({ "name": format!("{bot_name} • Interactive Menu Hub") });
    if let Some(ref icon) = bot_icon {
        author_obj["icon_url"] = json!(icon);
    }

    let dots: String = (0..MENU_HUB_TOTAL_PAGES)
        .map(|i| if i == page { "●" } else { "○" })
        .collect::<Vec<_>>()
        .join(" ");

    let active_filter = state.audio_filter();
    let filter_label = if active_filter == "off" {
        "Normal".to_string()
    } else {
        active_filter
    };

    let (title, color, description, fields) = match page {
        0 => (
            "🏠 Ringkasan & Navigasi",
            0x5865F2u32,
            format!(
                "`{dots}`  **Halaman 1 / 5**\n> Selamat datang di **{bot_name}**! Pilih halaman lewat **dropdown**, tombol **Prev / Next**, atau buka panel langsung di bawah."
            ),
            json!([
                { "name": "📡 Status Voice", "value": status_short, "inline": true },
                { "name": "🔊 Channel Aktif", "value": voice_ch, "inline": true },
                { "name": "⚡ Ping & Uptime", "value": format!("`{ping_text}` • `{uptime}`"), "inline": true },
                {
                    "name": "🛰️ Audio Engine",
                    "value": format!("Node {node_name} • Vol `{}%` • Filter `{filter_label}`", state.volume_percent()),
                    "inline": false
                },
                {
                    "name": "📑 Daftar Halaman Menu",
                    "value": "```\n1. 🏠 Ringkasan & Status Bot\n2. 🎧 Voice 24/7, Leave & Sleep Timer\n3. 🎵 Music, Search, Seek & Lyrics\n4. 💾 Saved Playlists & Lavalink Nodes\n5. ⚙️ Settings, Info, Admin & Web Panel\n```",
                    "inline": false
                }
            ]),
        ),
        1 => (
            "🎧 Voice 24/7, Leave & Sleep Timer",
            0x2ECC71u32,
            format!(
                "`{dots}`  **Halaman 2 / 5**\n> Kontrol voice Always-On 24/7 (auto-reconnect & DAVE E2EE) serta jadwal tidur otomatis."
            ),
            json!([
                {
                    "name": "⚡ Slash Commands",
                    "value": "> `/voice` — Buka Voice Panel (Join, Leave, Mute, Deafen & dropdown channel)\n> `/leave` — Keluar dari voice channel & hentikan musik\n> `/timer [menit] [aksi]` — Pasang Sleep Timer otomatis stop/leave *(contoh: `/timer 30`)*",
                    "inline": false
                },
                {
                    "name": "💬 Shortcut Tag Bot",
                    "value": format!(
                        "> `@{bot_name} #nama-voice` — Langsung pindah & stay di voice channel\n> `@{bot_name} join` — Ikut masuk ke voice channel tempat kamu berada\n> `@{bot_name} leave` / `dc` — Keluar dari voice channel\n> `@{bot_name} timer 30` — Pasang timer 30 menit *(atau `@{bot_name} timer` buka panel)*"
                    ),
                    "inline": false
                }
            ]),
        ),
        2 => (
            "🎵 Music, Search, Seek & Lyrics",
            0x9B59B6u32,
            format!(
                "`{dots}`  **Halaman 3 / 5**\n> Putar musik dari **YouTube, YT Music, Spotify (track/album/playlist), SoundCloud & Deezer**, cari lagu, lompat durasi, dan baca lirik."
            ),
            json!([
                {
                    "name": "⚡ Slash Commands",
                    "value": "> `/play <judul / link>` — Putar lagu atau tambahkan ke antrean\n> `/search <judul>` — Pilih dari 5 hasil pencarian lewat dropdown\n> `/seek <waktu>` — Lompat durasi *(contoh: `1:30`, `90`, `+15`, `-15`)*\n> `/lyrics [judul]` — Tampilkan lirik lagu yang diputar / judul tertentu\n> `/skip` • `/stop` • `/queue` — Lewati, hentikan, atau cek antrean",
                    "inline": false
                },
                {
                    "name": "💬 Shortcut Tag Bot",
                    "value": format!(
                        "> `@{bot_name} play <judul/link>` • `@{bot_name} search <judul>`\n> `@{bot_name} seek 1:30` • `@{bot_name} lyrics [judul]`\n> `@{bot_name} skip` • `back` • `pause` • `stop` • `queue` • `np`"
                    ),
                    "inline": false
                },
                {
                    "name": "🎛️ Tombol MUSIC PANEL",
                    "value": "Baris 1: `🔉 Down` `⏮️ Back` `⏸️ Pause` `⏭️ Skip` `🔊 Up`\nBaris 2: `🔀 Shuffle` `🔁 Loop` `⏹️ Stop` `♾️ AutoPlay` `📜 Playlist`\nBaris 3: `⏪ -15s` `⏩ +15s` `🎤 Lyrics` `💾 Save` `📖 Menu`",
                    "inline": false
                }
            ]),
        ),
        3 => (
            "💾 Saved Playlists & Lavalink Nodes",
            0x1DB954u32,
            format!(
                "`{dots}`  **Halaman 4 / 5**\n> Simpan antrean favoritmu secara permanen dan kelola node audio Lavalink v4."
            ),
            json!([
                {
                    "name": "📁 Saved Playlists (`/playlist`)",
                    "value": format!(
                        "> `/playlist` atau `@{bot_name} playlist` — Buka panel playlist *(klik dropdown langsung putar / hapus!)*\n> `/playlist action:save name:<nama>` — Simpan lagu & antrean saat ini\n> `/playlist action:load name:<nama>` — Muat playlist tersimpan ke antrean\n> `/playlist action:delete name:<nama>` — Hapus playlist"
                    ),
                    "inline": false
                },
                {
                    "name": "🛰️ Server Audio Lavalink (`/node`)",
                    "value": format!(
                        "> `/node` atau `@{bot_name} node` — Cek status node aktif & pindah lewat dropdown\n> Klik **`➕ Tambah Node`** untuk input server Lavalink v4 sendiri *(otomatis dites & disimpan)*"
                    ),
                    "inline": false
                }
            ]),
        ),
        _ => (
            "⚙️ Settings, Info, Admin & Web Panel",
            0xE67E22u32,
            format!(
                "`{dots}`  **Halaman 5 / 5**\n> Atur perilaku bot secara live tanpa edit `.env`, pantau statistik, dan kontrol lewat Web Dashboard multi-halaman."
            ),
            json!([
                {
                    "name": "📊 Statistik & Pengaturan Live",
                    "value": format!(
                        "> `/info` atau `@{bot_name} info` — Ping Gateway & Lavalink, uptime, server aktif, & tombol **➕ Invite Bot**\n> `/settings` atau `@{bot_name} settings` — Toggle **Public Controls**, **24/7 vs Auto-Leave**, Volume Default, & Sync Slash Commands"
                    ),
                    "inline": false
                },
                {
                    "name": "🛡️ Khusus Owner / Admin / Moderator",
                    "value": format!(
                        "> `/admin` atau `@{bot_name} admin` — Buka Admin Panel (**Reset Cache, Filter Audio, Volume 100%, & History**)\n> `/kick` • `/ban` • `/unban` • `/timeout` • `/untimeout` • `/warn` • `/warnings` — Moderasi member dasar\n> `/status <text> [type] [online]` — Ubah custom status bot *(Listening / Playing / Watching)*\n> `@{bot_name} resetcache` • `@{bot_name} resetfilter` • `@{bot_name} resetcmd`"
                    ),
                    "inline": false
                },
                {
                    "name": "🤖 AI Chat & Direct Message (DM)",
                    "value": format!(
                        "> `/ai` atau `@{bot_name} ai` — Buka **Menu AI Chat** *(status, token usage, toggle AI & DM)*\n> `/ask <pertanyaan>` • `/ai-reset` — Ngobrol AI, baca gambar/stiker/GIF, atau hapus memori\n> Chat langsung lewat **DM** *(jika Mode DM ON)*, reply balasan bot, atau tag `@{bot_name} <pesan>` *(Status: {})*",
                        crate::ai::status_summary(state).1
                    ),
                    "inline": false
                },
                {
                    "name": "🌐 Web Dashboard Multi-Page",
                    "value": "> Buka `IP:PORT` di browser untuk **Music Player + Seek Bar**, **Volume & 8 Audio Filters**, **Playlists & Sleep Timer**, **Node Switcher**, **AI Chat Config**, **Presence**, & **Live Console Log**.",
                    "inline": false
                }
            ]),
        ),
    };

    let prev_page = page.saturating_sub(1);
    let next_page = (page + 1).min(MENU_HUB_TOTAL_PAGES - 1);
    let is_first = page == 0;
    let is_last = page + 1 >= MENU_HUB_TOTAL_PAGES;

    let mut embed = json!({
        "author": author_obj,
        "title": title,
        "color": color,
        "description": description,
        "fields": fields,
        "footer": {
            "text": format!("Halaman {} dari {} • Ketik /help atau tag @{} kapan saja", page + 1, MENU_HUB_TOTAL_PAGES, bot_name)
        }
    });
    if let Some(icon) = bot_icon {
        embed["thumbnail"] = json!({ "url": icon });
    }

    let page_options = json!([
        {
            "label": "1. Ringkasan & Status Bot",
            "value": "0",
            "description": "Status voice, channel aktif, ping, uptime & daftar isi",
            "emoji": { "name": "🏠" },
            "default": page == 0
        },
        {
            "label": "2. Voice 24/7, Leave & Sleep Timer",
            "value": "1",
            "description": "/voice, /leave, /timer & shortcut join/dc",
            "emoji": { "name": "🎧" },
            "default": page == 1
        },
        {
            "label": "3. Music, Search, Seek & Lyrics",
            "value": "2",
            "description": "/play, /search, /seek, /lyrics, queue & Music Panel",
            "emoji": { "name": "🎵" },
            "default": page == 2
        },
        {
            "label": "4. Saved Playlists & Lavalink Nodes",
            "value": "3",
            "description": "/playlist permanen & manajemen node audio /node",
            "emoji": { "name": "💾" },
            "default": page == 3
        },
        {
            "label": "5. Settings, Info, Admin & Web Panel",
            "value": "4",
            "description": "/settings, /info, /status & Web Dashboard multi-halaman",
            "emoji": { "name": "⚙️" },
            "default": page == 4
        }
    ]);

    json!({
        "embeds": [embed],
        "components": [
            {
                "type": 1,
                "components": [
                    {
                        "type": 3,
                        "custom_id": "menu:jump",
                        "placeholder": "📑 Lompat langsung ke halaman menu...",
                        "options": page_options
                    }
                ]
            },
            {
                "type": 1,
                "components": [
                    {
                        "type": 2,
                        "style": 2,
                        "label": "⏮️",
                        "custom_id": "menu:first:0",
                        "disabled": is_first
                    },
                    {
                        "type": 2,
                        "style": 1,
                        "label": "◀️ Prev",
                        "custom_id": format!("menu:prev:{prev_page}"),
                        "disabled": is_first
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": format!("📄 {}/{}", page + 1, MENU_HUB_TOTAL_PAGES),
                        "custom_id": "menu:noop",
                        "disabled": true
                    },
                    {
                        "type": 2,
                        "style": 1,
                        "label": "Next ▶️",
                        "custom_id": format!("menu:next:{next_page}"),
                        "disabled": is_last
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": "⏭️",
                        "custom_id": format!("menu:last:{}", MENU_HUB_TOTAL_PAGES - 1),
                        "disabled": is_last
                    }
                ]
            },
            {
                "type": 1,
                "components": [
                    {
                        "type": 2,
                        "style": 2,
                        "label": "🎛️ Voice",
                        "custom_id": "voice:refresh"
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": "🎵 Music",
                        "custom_id": "mp:refresh"
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": "💾 Playlist",
                        "custom_id": "pl:refresh"
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": "⏱️ Timer",
                        "custom_id": "timer:refresh"
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": "📊 Info",
                        "custom_id": "info:refresh"
                    }
                ]
            }
        ]
    })
}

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
                "Bot telah keluar dari {ch_text} dan musik dihentikan (mode Always-On dijeda).\nPakai **`/voice`**, **`@{bot_name} join`**, atau **`@{bot_name} #nama-voice`** kapan saja untuk masuk lagi."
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

    let mut seen_values = std::collections::HashSet::new();
    let mut default_marked = false;
    let options: Vec<Value> = nodes
        .iter()
        .filter_map(|n| {
            let value: String = n.name.chars().take(100).collect();
            if value.is_empty() || !seen_values.insert(value.to_ascii_lowercase()) {
                return None;
            }
            let is_cur = !default_marked
                && active.as_ref().map(|a| a.name == n.name).unwrap_or(false);
            if is_cur {
                default_marked = true;
            }
            let is_custom = custom_nodes
                .iter()
                .any(|c| c.host.eq_ignore_ascii_case(&n.host) && c.port == n.port);
            let prefix = if is_custom { "⭐ " } else { "" };
            let label = if is_cur {
                format!("{prefix}{} (Aktif)", n.name)
            } else {
                format!("{prefix}{}", n.name)
            };
            let desc: String = format!(
                "{}:{} ({})",
                n.host,
                n.port,
                if n.secure { "SSL" } else { "HTTP" }
            )
            .chars()
            .take(100)
            .collect();
            Some(json!({
                "label": label.chars().take(100).collect::<String>(),
                "value": value,
                "description": desc,
                "default": is_cur
            }))
        })
        .take(25)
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
            },
            {
                "type": 2,
                "style": 2,
                "label": "📖 Menu",
                "custom_id": "menu:page:0"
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
