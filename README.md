# Kei Archive Bot — 24/7 Discord Voice & Music Bot (Rust)

Bot Discord ultra-ringan berbasis Rust murni (Gateway v10 + Voice Gateway v8 + UDP IP Discovery + DAVE E2EE) dengan **Music Player (YouTube, YouTube Music, Spotify)**, **Discord UI interaktif**, dan **Web Dashboard**, dioptimalkan untuk hosting hemat resource (512 MB RAM / 1 GB Disk / watchdog CPU).

## Struktur Proyek

```text
kei-archive-bot/
├── Cargo.toml                  # Entrypoint Pterodactyl (compile <1 dtk, 0 dependensi)
├── launcher/
│   └── main.rs                 # Auto-updater & launcher binary prebuilt dari GitHub Releases
├── kei-bot/                    # Source code bot utama
│   ├── Cargo.toml
│   └── src/
│       ├── main.rs             # Entrypoint bot (gateway, music player, dashboard)
│       ├── config.rs           # Konfigurasi .env, PresenceConfig, simpan .bin/state.json
│       ├── state.rs            # Shared state (status voice, antrean lagu, log)
│       ├── discord/            # Semua fitur Discord
│       │   ├── gateway.rs      # Discord Gateway v10, heartbeat/ping, presence, voice state
│       │   ├── guild_cache.rs  # Cache daftar server & voice channel
│       │   ├── rest.rs         # Helper Discord REST API & cek permission admin
│       │   ├── slash_commands.rs # Definisi slash command & atomic sync/reset
│       │   ├── interactions.rs # Handler slash command, tombol, & dropdown
│       │   ├── mentions.rs     # Handler @Bot (ping, menu, play, #channel, dll.)
│       │   └── ui_embeds.rs    # Embed Voice Panel, Music Panel, & Queue
│       ├── voice/              # Koneksi Voice & Enkripsi
│       │   ├── connection.rs   # Voice Gateway v8, UDP IP discovery, audio sender 20ms
│       │   ├── encryption.rs   # RTP/AEAD (AES-256-GCM / XChaCha20-Poly1305)
│       │   └── dave_e2ee.rs    # Protokol DAVE E2EE Discord
│       ├── music/              # Mesin Pemutar Musik
│       │   ├── player.rs       # Player loop (queue, history, back, skip, shuffle, loop, autoplay)
│       │   ├── resolver.rs     # Deteksi & resolver YouTube / YT Music / Spotify
│       │   ├── youtube.rs      # yt-dlp + qjs sementara (auto-hapus selesai cari)
│       │   ├── spotify.rs      # Parser track / album / playlist / shortlink Spotify
│       │   └── audio_stream.rs # Demuxer streaming Opus (WebM/Ogg via Symphonia)
│       └── dashboard/          # Web Dashboard & Admin Panel
│           ├── server.rs       # HTTP server ringan (auto-detect SERVER_PORT)
│           ├── routes.rs       # Endpoint /api/status, /api/action, /invite
│           └── index.html      # Tampilan web dashboard
└── .github/workflows/
    └── release-bot.yml         # Auto-build binary Linux statis (x86_64 & aarch64)
```

## Fitur Utama
- **Always-On Voice 24/7:** Auto-reconnect + DAVE E2EE, tidak wajib isi `GUILD_ID`/`VOICE_CHANNEL_ID` (bisa langsung pilih via `#voice-channel`, `/voice`, atau Web Dashboard).
- **Music Player:** Mendukung pencarian judul, link **YouTube**, **YouTube Music**, dan **Spotify** (track/album/playlist/shortlink) dengan **MUSIC PANEL** interaktif (Back, Pause, Skip, Stop, Shuffle, Loop, AutoPlay, Playlist).
- **Discord UI & Mention:** Slash commands (`/voice`, `/play`, `/skip`, `/stop`, `/queue`, `/status`) + tag `@Bot` (`ping`, `menu`, `play`, `#channel`, `resetcmd`).
- **Web Dashboard & Admin Panel:** Kontrol voice & musik, tombol Invite Bot, custom bot presence (`Playing`/`Listening`/`Watching`/`Competing`), dan tombol Reset & Sync Slash Commands.

## Cara Setup
1. Salin `.env.example` ke `.env` dan isi minimal `DISCORD_TOKEN` (opsional: `OWNER_ID`, `WEB_PASSWORD`, `YTDLP_COOKIES`, dll.).
2. Jalankan di Pterodactyl dengan startup command:
   ```bash
   if [[ -d .git ]] && [[ 1 == "1" ]]; then git pull; fi; cargo run --release
   ```
