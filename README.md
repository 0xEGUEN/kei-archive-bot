# Discord Always-On Voice Bot (Rust)

Bot Discord ultra-ringan berbasis Rust murni (tanpa `serenity`, `songbird`, `cmake`, maupun `libopus`) untuk stay 24/7 di satu voice channel dengan dukungan Discord Gateway v10, Voice Gateway v8, UDP IP Discovery, dan DAVE E2EE (`davey`).

Dirancang agar muat dan stabil di hosting gratis berspesifikasi kecil seperti **Pterodactyl 512 MB RAM / 1 GB Disk / 100% CPU**.

## Optimasi Resource
- **Tanpa library berat:** Langsung berbicara ke Discord Gateway v10 & Voice Gateway v8 lewat `tokio-tungstenite` + `rustls` + `davey`.
- **Aman compile di 512 MB RAM:** `.cargo/config.toml` membatasi `jobs = 1` dan `[profile.release]` memakai `opt-level = 1`, `lto = false`, `debug = false`, `incremental = false`, `panic = "abort"`, `strip = true`.
- **Hemat RAM saat jalan:** Runtime Tokio single-threaded (`current_thread`).
- **Auto-reconnect:** Exponential backoff (`5s`–`60s`) jika gateway/voice putus atau bot di-kick/dipindah channel.
- **Pterodactyl-friendly:** Mendukung `.env` maupun Environment Variables panel, `Cargo.lock` di-ignore agar `git pull` otomatis tidak konflik, serta mendukung `SIGINT` dan `SIGTERM`.

## Cara Setup

1. **Buat Bot di Discord Developer Portal**
   - Buka https://discord.com/developers/applications -> **New Application**.
   - Menu **Bot** -> salin **Token**.
   - Menu **OAuth2** -> **URL Generator**:
     - Scope: `bot`
     - Bot Permissions: `View Channels`, `Connect`
   - Invite bot ke server kamu.

2. **Konfigurasi Environment**
   Isi `.env` (salin dari `.env.example`) atau set Environment Variables:
   - `DISCORD_TOKEN`
   - `GUILD_ID`
   - `VOICE_CHANNEL_ID`
   - `SELF_MUTE` (opsional, default `true`)
   - `SELF_DEAF` (opsional, default `true`)

3. **Jalankan**
   ```bash
   if [[ -d .git ]] && [[ 1 == "1" ]]; then git pull; fi; cargo run --release
   ```
