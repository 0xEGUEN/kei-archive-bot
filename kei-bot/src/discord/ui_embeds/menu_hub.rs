use serde_json::{json, Value};

use crate::state::{format_duration, AppState, VoiceStatus};

pub const MENU_HUB_TOTAL_PAGES: usize = 5;
const MENU_BANNER_URL: &str =
    "https://raw.githubusercontent.com/0xEGUEN/kei-archive-bot/main/kei-bot/src/discord/assets/menu_banner.gif";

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
                "`{dots}`  **Halaman 1 / 5**\n> Selamat datang di **{bot_name}**! Pilih halaman atau langsung buka panel fitur lewat tombol-tombol di bawah."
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
                        "> `/admin` atau `@{bot_name} admin` — Buka Admin Panel (**Reset Cache, Filter Audio, Volume 100%, & History**)\n> `/antiphish` atau `@{bot_name} blacklistimg` — **Anti-Phishing Gambar** *(anti-MrBeast & anti-hack spray lintas channel)*\n> `/setavatar` atau `@{bot_name} setavatar` — Ganti/reset foto profil bot *(khusus Owner)*\n> Di DM bot: `send <channel_id> <pesan>` atau `dm <user_id> <pesan>` — Kirim pesan ke channel atau DM user *(khusus Owner)*\n> `/kick` • `/ban` • `/unban` • `/timeout` • `/untimeout` • `/warn` • `/warnings` • `/purge` — Moderasi member & hapus pesan\n> `/status <text> [type] [online]` — Ubah custom status bot *(Listening / Playing / Watching)*\n> `@{bot_name} resetcache` • `@{bot_name} resetfilter` • `@{bot_name} resetcmd`"
                    ),
                    "inline": false
                },
                {
                    "name": "🎮 Game Party & Otak (`/game`)",
                    "value": format!(
                        "> `/game` atau `@{bot_name} game` — **Game Center Hub** + **🏆 Leaderboard Server**\n> **❓ Trivia** *(40+ soal & AI tak terbatas)* • **💣 Bom Angka (1–100)** • **🔤 Tebak Kata Acak** • **🎵 Tebak Lagu (VC)**\n> Shortcut: `@{bot_name} trivia` • `bom` • `tebakkata` • `tebaklagu` • `lb`"
                    ),
                    "inline": false
                },
                {
                    "name": "🤖 AI Chat, Media & Direct Message (DM)",
                    "value": format!(
                        "> `/ai` atau `@{bot_name} ai` — Buka **Menu AI Chat** *(status, token usage, toggle AI & DM)*\n> `/ai-voice` atau `@{bot_name} voiceai` — Menu **Voice AI** *(🚧 Dalam Pengembangan)*\n> `/ask <pertanyaan>` • `/ai-reset` — Ngobrol AI, baca gambar/stiker/GIF, atau hapus memori\n> `/gif <query>` • `/image <query> [source]` — Cari & kirim GIF (Tenor) atau gambar (Pinterest / Web)\n> Shortcut tag/DM: `@{bot_name} gif ...` • `pinterest ...` • `image ...` • chat DM langsung *(Status: {})*",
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
    let embeds = if page == 0 {
        vec![
            json!({
                "color": color,
                "image": { "url": MENU_BANNER_URL }
            }),
            embed,
        ]
    } else {
        vec![embed]
    };

    let page_tabs: [(&str, usize); MENU_HUB_TOTAL_PAGES] = [
        ("🏠 1. Home", 0),
        ("🎧 2. Voice", 1),
        ("🎵 3. Music", 2),
        ("💾 4. Playlist", 3),
        ("⚙️ 5. System", 4),
    ];
    let page_buttons: Vec<Value> = page_tabs
        .iter()
        .map(|(label, idx)| {
            let active = page == *idx;
            json!({
                "type": 2,
                "style": if active { 1 } else { 2 },
                "label": label,
                "custom_id": format!("menu:page:{idx}"),
                "disabled": active
            })
        })
        .collect();

    json!({
        "embeds": embeds,
        "components": [
            {
                "type": 1,
                "components": page_buttons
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
                        "label": "🌐 Node",
                        "custom_id": "node:refresh"
                    }
                ]
            },
            {
                "type": 1,
                "components": [
                    {
                        "type": 2,
                        "style": 2,
                        "label": "🤖 AI Chat",
                        "custom_id": "ai:refresh"
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": "🗣️ Voice AI",
                        "custom_id": "ai:voice_panel"
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": "⚙️ Settings",
                        "custom_id": "set:refresh"
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": "🛡️ Admin",
                        "custom_id": "admin:refresh"
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": "📊 Info",
                        "custom_id": "info:refresh"
                    }
                ]
            },
            {
                "type": 1,
                "components": [
                    {
                        "type": 2,
                        "style": 3,
                        "label": "🎮 Game Party",
                        "custom_id": "gm:hub"
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": "🏆 Leaderboard",
                        "custom_id": "gm:lb"
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": "🛡️ Anti-Phish",
                        "custom_id": "ap:refresh"
                    }
                ]
            }
        ]
    })
}
