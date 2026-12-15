# Kei Archive Bot — 24/7 Discord Voice & Music Bot (Rust + Lavalink v4)

Bot Discord ultra-ringan berbasis **Rust murni** (Discord Gateway v10 + **Lavalink v4** auto-failover pool) dengan **Music Player (YouTube, YouTube Music, Spotify, SoundCloud/Deezer fallback)**, **UI Discord interaktif**, dan **Web Dashboard lengkap** — dioptimalkan untuk hosting hemat resource (512 MB RAM / 1 GB Disk / Pterodactyl).

## Fitur Utama

- **Always-On Voice 24/7 & Auto-Leave:** Bisa standby 24/7 di voice channel atau otomatis keluar saat channel sepi (atur di `/settings` atau Web Dashboard). Tidak wajib mengisi `GUILD_ID`/`VOICE_CHANNEL_ID` di `.env` — cukup pilih via `/voice`, `@Bot #voice-channel`, atau Web UI.
- **Lavalink v4 Auto-Failover & Node Manager:**
  - Terhubung otomatis ke pool public Lavalink v4 dengan ranking berbasis ping & CPU, auto-failover saat node bermasalah, serta fallback otomatis ke SoundCloud/Deezer jika track YouTube dibatasi (*age-gated* / gagal muat).
  - Menu `/node` di Discord (termasuk modal untuk menambah custom node) dan switcher/custom node langsung di Web Dashboard.
- **Music Player Lengkap:**
  - Mendukung pencarian judul, link **YouTube**, **YouTube Music**, dan **Spotify** (track / album / playlist / shortlink).
  - **Progress Bar + `/seek`** (dukung format `1:30`, `90`, `+15`, `-15`), kontrol Back, Pause/Resume, Skip, Stop, Shuffle, Loop (`Off`/`Track`/`Queue`), AutoPlay, & Volume (`10%–150%`).
  - **Audio Filter Presets (Lavalink v4):** Normal, Bassboost, Nightcore, Slowed, Vaporwave, 8D Audio, Karaoke, dan Tremolo.
  - **`/search`** interaktif (pilih dari 5 hasil terbaik lewat dropdown) dan **`/lyrics`** dengan navigasi halaman.
  - **Saved Playlists (`/playlist`):** Simpan antrean lagu permanen di `.bin/playlists.json`, muat kembali, atau hapus kapan saja.
  - **Sleep Timer (`/timer`):** Atur waktu otomatis keluar voice atau berhenti memutar musik (1–480 menit).
- **Menu Hub & Kontrol Admin:**
  - Menu Hub 5 halaman (`/help` atau tag `@Bot`), `/info` (statistik ping, uptime, node, & tombol Invite), `/settings` (Public Controls, 24/7 vs Auto-Leave, Volume Default), `/admin` (Reset Cache memori, Filter Audio, Volume 100%, & Riwayat Lagu), dan `/status` (custom bot presence).
  - Auto-detect pemilik bot dari Discord Application API untuk kontrol admin/voice.
- **Web Dashboard Modern:**
  - Live progress bar & interactive seek slider (`-15s` / `+15s` / drag), volume slider, audio filter pills, queue manager (hapus lagu per item), playlist manager, sleep timer, Lavalink node switcher + form tambah custom node, kontrol voice & settings, editor custom bot presence, kartu Reset Cache & Filter Audio, tombol Reset & Sync Slash Commands, serta Live Console Log.

## Daftar Perintah

### Slash Commands

| Command | Deskripsi |
| :--- | :--- |
| `/voice` | Buka panel kontrol Always-On Voice & Music |
| `/leave` | Keluarkan bot dari voice channel & hentikan musik (simpan state jeda) |
| `/play <query>` | Putar musik dari judul, YouTube, YouTube Music, atau Spotify |
| `/search <query>` | Cari lagu dan pilih dari 5 hasil terbaik via dropdown |
| `/skip` | Lewati lagu yang sedang diputar |
| `/stop` | Hentikan musik & kosongkan antrean (tetap di voice) |
| `/queue` | Lihat lagu yang sedang diputar (dengan progress bar) & antrean |
| `/seek <time>` | Lompat ke durasi tertentu (`1:30`, `90`, `2m15s`, `+15`, `-15`) |
| `/lyrics [query]` | Tampilkan lirik lagu yang sedang diputar atau berdasarkan judul |
| `/playlist [action] [name]` | Kelola playlist tersimpan (`list`, `save`, `load`, `delete`) |
| `/timer [minutes] [action]` | Pasang atau batalkan Sleep Timer (`leave` / `stop` / `cancel`) |
| `/node` | Cek status server Lavalink, pindah node, atau tambah custom node |
| `/settings` | *[Admin/Owner]* Atur Public Controls, 24/7 vs Auto-Leave, & Volume Default |
| `/admin` | *[Admin/Owner]* Buka Admin Panel (Reset Cache, Filter Audio, Volume 100%, & History) |
| `/status <text> [type] [online]` | *[Admin/Owner]* Ubah custom presence/status bot |
| `/ai` | Buka Menu AI Chat (status, model, memori channel, tombol Tanya AI, & toggle) |
| `/ask <prompt>` | Ngobrol atau tanya apa saja ke AI Chat Kei (sadar konteks musik & memori channel) |
| `/ai-reset` | Hapus memori percakapan AI di channel ini |
| `/kick @user [reason]` | *[Mod]* Keluarkan member dari server |
| `/ban @user [reason] [delete_days]` | *[Mod]* Ban permanen member (+ opsional hapus pesan 0–7 hari) |
| `/unban <user_id> [reason]` | *[Mod]* Cabut ban user berdasarkan User ID |
| `/timeout @user <duration> [reason]` | *[Mod]* Mute/timeout member sementara (`30s`, `10m`, `2h`, `1d`, maks `28d`) |
| `/untimeout @user [reason]` | *[Mod]* Lepaskan timeout/mute dari member |
| `/warn @user <reason>` | *[Mod]* Beri peringatan (warn) tertulis & simpan ke `.bin/warns.json` |
| `/warnings @user` | *[Mod]* Lihat & hapus catatan warn member |
| `/info` | Statistik bot (ping Gateway & Lavalink, uptime, node, server) & tombol Invite |
| `/help` | Buka Menu Hub 5 halaman berisi seluruh perintah & pintasan panel |

### Pintasan `@Bot` Mention

Cukup mention `@Bot` di channel teks:
- `@Bot` / `@Bot help` / `@Bot menu` — buka Menu Hub
- `@Bot play <judul/link>` atau `@Bot p <judul/link>` — putar/antre musik
- `@Bot search <judul>` — cari & pilih lagu
- `@Bot skip`, `@Bot stop`, `@Bot queue`, `@Bot seek <waktu>`, `@Bot lyrics [judul]`
- `@Bot #nama-voice-channel` atau `@Bot join` — pindahkan/masukkan bot ke voice channel
- `@Bot leave` / `@Bot dc` — keluarkan bot dari voice
- `@Bot playlist`, `@Bot timer`, `@Bot node`, `@Bot settings`, `@Bot admin`, `@Bot resetcache`, `@Bot resetfilter`, `@Bot info`, `@Bot ping`, `@Bot resetcmd`
- `@Bot ai` / `@Bot aimenu` — buka Menu AI Chat interaktif (ada tombol **💬 DM: ON/OFF**)
- `@Bot <pesan bebas>` / `@Bot ask <pertanyaan>` / `@Bot ai-reset` (atau reply langsung balasan bot / chat di `AI_CHANNEL_ID` / **DM langsung ke bot**) — AI Chat *(jika `AI_API_KEY` belum diisi, bot otomatis menampilkan info bahwa fitur masih dalam pengembangan)*

## Struktur Proyek

```text
kei-archive-bot/
├── Cargo.toml                     # Entrypoint Pterodactyl (compile <1 dtk, 0 dependensi)
├── launcher/
│   └── main.rs                    # Auto-updater & launcher binary prebuilt dari GitHub Releases
├── kei-bot/                       # Source code bot utama
│   ├── Cargo.toml
│   └── src/
│       ├── main.rs                # Entrypoint bot (gateway, Lavalink, player, timers, dashboard)
│       ├── ai.rs                  # AI Chat OpenAI-compatible (vision, mention, token usage, kuota, memori)
│       ├── ai_actions.rs          # Eksekutor aksi musik & voice langsung dari obrolan AI (play/loop/join/dll.)
│       ├── ai_media.rs            # Ekstraktor gambar, stiker Discord, & reply media ke base64 multimodal
│       ├── admin_tools.rs         # Logika inti admin (snapshot cache, clear cache/history, reset filter & volume)
│       ├── moderation_tools.rs    # Logika moderasi member (kick, ban, unban, timeout, parse durasi, .bin/warns.json)
│       ├── config.rs              # Konfigurasi .env, PresenceConfig, simpan .bin/state.json
│       ├── state.rs               # Shared state (voice, queue, filter, nodes, timer, playlists)
│       ├── discord/               # Semua fitur Discord
│       │   ├── admin.rs           # Panel /admin Discord, handler tombol, & shortcut mention admin
│       │   ├── ai.rs              # Menu /ai Discord, /ask, /ai-reset, modal, tombol, & mention AI
│       │   ├── moderation.rs      # Handler slash & panel moderasi (/kick, /ban, /timeout, /warn, /warnings)
│       │   ├── gateway.rs         # Discord Gateway v10, heartbeat/ping, presence, voice state
│       │   ├── guild_cache.rs     # Cache daftar server & voice channel
│       │   ├── rest.rs            # Helper Discord REST API, auto-detect owner & permission
│       │   ├── slash_commands.rs  # Definisi 27 slash command & atomic sync/reset
│       │   ├── interactions.rs    # Handler slash command, tombol, dropdown, & modal
│       │   ├── mentions.rs        # Handler @Bot mention shortcuts
│       │   ├── ui_embeds.rs       # Embed Menu Hub, Voice Panel, Music Panel, Queue, & Node
│       │   ├── panels_extra.rs    # Embed Search, Lyrics, Playlist, Timer, Settings, & Info
│       │   └── timers.rs          # Background loop Sleep Timer & Auto-Leave saat voice sepi
│       ├── music/                 # Mesin Pemutar Musik (Lavalink v4)
│       │   ├── lavalink.rs        # Klien Lavalink v4 WS/REST, node pool, failover, & filters
│       │   ├── player.rs          # Player loop (queue, history, seek, volume, loop, autoplay)
│       │   ├── resolver.rs        # Deteksi & resolver YouTube / YT Music / Spotify
│       │   ├── spotify.rs         # Parser track / album / playlist / shortlink Spotify
│       │   ├── lyrics.rs          # Pencari & pagination lirik lagu
│       │   └── playlists.rs       # Penyimpanan playlist permanen (.bin/playlists.json)
│       ├── voice/                 # Modul voice / DAVE E2EE
│       │   ├── connection.rs
│       │   ├── encryption.rs
│       │   └── dave_e2ee.rs
│       └── dashboard/             # Web Dashboard & Admin Panel
│           ├── server.rs          # HTTP server ringan & static asset router (auto-detect SERVER_PORT)
│           ├── routes.rs          # Endpoint /api/status, /api/action, /invite, /health
│           ├── admin_actions.rs   # Endpoint maintenance admin (reset cache, filter, volume, history)
│           ├── ai_actions.rs      # Status JSON & endpoint aksi AI Chat (toggle, config, quota, memory)
│           └── web/               # Frontend Web Dashboard (terpisah rapi, di-embed via include_str!)
│               ├── index.html     # Markup struktur 5 halaman dashboard
│               ├── styles.css     # Styling tema gelap & layout responsif
│               └── js/            # Modul JavaScript terpisah
│                   ├── core.js    # Navigasi halaman, auth, toast, helper format, & sendAction
│                   ├── music.js   # Music player, seek bar, volume, filter, playlist, timer, & nodes
│                   ├── admin_ai.js # Presence, konfigurasi AI Chat, token usage, & Live Logs
│                   └── status.js  # Polling /api/status & renderer live seluruh halaman
└── .github/workflows/
    └── release-bot.yml            # Auto-build binary Linux statis (x86_64 & aarch64)
```

## Konfigurasi & Cara Setup

1. Salin `.env.example` menjadi `.env`, lalu isi minimal `DISCORD_TOKEN`.

| Variabel | Wajib | Keterangan |
| :--- | :---: | :--- |
| `DISCORD_TOKEN` | Ya | Token bot dari Discord Developer Portal |
| `GUILD_ID`, `VOICE_CHANNEL_ID` | Tidak | Target awal voice channel (bisa dipilih langsung dari Discord / Web UI) |
| `OWNER_ID` | Tidak | Discord User ID pemilik bot (juga terdeteksi otomatis dari Application API) |
| `SELF_MUTE`, `SELF_DEAF` | Tidak | Status mute/deafen awal bot (`true`/`false`) |
| `PUBLIC_CONTROLS` | Tidak | `true` agar semua member bisa kontrol voice/musik (default `false`) |
| `DM_ENABLED` | Tidak | `true` agar bot membalas chat & menu lewat Direct Message / DM (default `true`, bisa di-toggle ON/OFF di `/ai`, `/settings`, & Web UI) |
| `BOT_ONLINE_STATUS`, `BOT_STATUS_TYPE`, `BOT_STATUS_TEXT` | Tidak | Status presence awal (`online`/`idle`/`dnd`/`invisible`, `listening`/`playing`/dll.) |
| `WEB_ENABLED`, `WEB_PORT`, `WEB_PASSWORD` | Tidak | Aktifkan Web Dashboard (otomatis baca `SERVER_PORT` di Pterodactyl, default `8080`) |
| `LAVALINK_NODES` | Tidak | Daftar custom Lavalink v4 (`host:port:password:secure`, pisahkan koma). Kosongkan untuk otomatis memakai public pool |
| `LAVALINK_HOST`, `LAVALINK_PORT`, `LAVALINK_PASSWORD`, `LAVALINK_SECURE` | Tidak | Alternatif untuk satu node Lavalink kustom |
| `AI_API_KEY` | Tidak | API key untuk fitur AI Chat (auto-detect prefix `AIza` Gemini, `gsk_` Groq, `sk-or-` OpenRouter). Jika kosong, bot menampilkan status *dalam pengembangan* |
| `AI_BASE_URL`, `AI_MODEL`, `AI_SYSTEM_PROMPT`, `AI_CHANNEL_ID`, `AI_ENABLED`, `AI_COOLDOWN_SECS`, `AI_MAX_TOKENS`, `AI_TOKEN_LIMIT` | Tidak | Kustomisasi endpoint OpenAI-compatible, model, persona, channel khusus AI, cooldown, batas output, & kuota total token (untuk hitung sisa token) |

2. **Jalankan di Pterodactyl** dengan startup command:
   ```bash
   if [[ -d .git ]] && [[ 1 == "1" ]]; then git pull; fi; cargo run --release
   ```
   Launcher akan otomatis mengunduh binary prebuilt dari GitHub Releases (sangat ringan di RAM & CPU).

3. **Build / Jalankan Lokal (Development):**
   ```bash
   cargo check --manifest-path kei-bot/Cargo.toml
   cargo run --manifest-path kei-bot/Cargo.toml
   ```
