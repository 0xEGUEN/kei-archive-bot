# Discord Always-On Voice Bot (Rust + Discord UI + Web Dashboard)

Bot Discord ultra-ringan berbasis Rust murni (Gateway v10 + Voice Gateway v8 + UDP IP Discovery + DAVE E2EE) dengan **Menu Interaktif di Discord (`/voice`)** dan **Web Dashboard UI**, dioptimalkan untuk hosting gratis berspesifikasi kecil seperti **Pterodactyl 512 MB RAM / 1 GB Disk / watchdog CPU**.

## Fitur UI & Kontrol
- **Menu Interaktif di Discord (`/voice`):**
  - Embed status live (Connected / Connecting / Paused / Disconnected, channel aktif, mute/deafen, DAVE version, uptime).
  - Tombol **Join / Reconnect**, **Leave (Pause)**, **Mute / Unmute**, **Deafen / Undeafen**, **Refresh**.
  - Dropdown **Pindah Voice Channel** langsung dari daftar Voice/Stage channel di server.
- **Web Dashboard UI (Browser):**
  - Otomatis aktif di alamat/port server (`SERVER_PORT` di Pterodactyl, misalnya `http://IP:PORT`, default `8080`).
  - Menampilkan status live, daftar dropdown voice channel, tombol kontrol, dan **Live Console Log**.
  - Mendukung penguncian aksi dengan `WEB_PASSWORD` (opsional di `.env`).

## Arsitektur Build Terpisah (Anti-CPU Tinggi di Panel)
- **GitHub Actions (`.github/workflows/release-bot.yml`)** otomatis meng-compile binary Linux statis (`x86_64` & `aarch64` musl) dari folder `bot/` setiap push ke `main` dan menerbitkannya ke Release `latest-bin`.
- **Root launcher (`Cargo.toml` + `src/main.rs`)** tidak punya dependensi (compile < 1 detik di server), mengecek SHA-256 binary `.bin/kei-bot`, dan langsung menjalankannya.

## Cara Setup
1. Invite bot dengan scope **`bot`** + **`applications.commands`** dan permission **`View Channels`** + **`Connect`**.
2. Isi `.env` (salin dari `.env.example`) atau Environment Variables panel:
   - `DISCORD_TOKEN`, `GUILD_ID`, `VOICE_CHANNEL_ID`
   - Opsional: `SELF_MUTE`, `SELF_DEAF`, `WEB_ENABLED`, `WEB_PORT`, `WEB_PASSWORD`, `PUBLIC_CONTROLS`
3. Jalankan dengan startup command Pterodactyl:
   ```bash
   if [[ -d .git ]] && [[ 1 == "1" ]]; then git pull; fi; cargo run --release
   ```
