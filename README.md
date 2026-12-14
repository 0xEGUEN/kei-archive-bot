# Discord Always-On Voice Bot (Rust)

Bot Discord ringan berbasis Rust murni (`serenity` + `songbird` gateway + voice WebSocket/UDP + `davey` DAVE E2EE) untuk stay 24/7 di satu voice channel tertentu. Dirancang agar bisa langsung dijalankan di **Pterodactyl / container Rust standar** tanpa perlu install `cmake` atau `libopus-dev`.

## Fitur
- **Tanpa `cmake` / `libopus`:** Tidak memakai audio driver berat, jadi cepat di-compile dan hemat RAM saat `cargo run --release`.
- **DAVE E2EE Ready:** Mendukung Discord Voice Gateway v8 + protokol DAVE (`davey`).
- **Auto-Reconnect:** Exponential backoff (`5s`–`60s`) jika koneksi terputus atau bot di-kick/dipindah dari voice channel target.
- **Pterodactyl-Friendly:** Mendukung environment variable langsung dari panel maupun file `.env`, aman untuk `git pull` otomatis (`Cargo.lock` di-ignore agar tidak konflik saat auto-update), serta menangani `SIGINT` dan `SIGTERM`.

## Cara Setup

1. **Buat Bot di Discord Developer Portal**
   - Buka https://discord.com/developers/applications -> **New Application**.
   - Menu **Bot** -> salin **Token**.
   - Menu **OAuth2** -> **URL Generator**:
     - Scope: `bot`
     - Bot Permissions: `View Channels`, `Connect`
   - Invite bot ke server kamu.

2. **Ambil `GUILD_ID` dan `VOICE_CHANNEL_ID`**
   - Aktifkan **Developer Mode** di Discord (**Settings -> Advanced**).
   - Klik kanan server -> **Copy Server ID** (`GUILD_ID`).
   - Klik kanan voice channel tujuan -> **Copy Channel ID** (`VOICE_CHANNEL_ID`).

3. **Konfigurasi Environment**
   - Buat file `.env` (salin dari `.env.example`) **atau** langsung isi environment variable `DISCORD_TOKEN`, `GUILD_ID`, `VOICE_CHANNEL_ID` (opsional `SELF_MUTE`, `SELF_DEAF`) di panel hosting.

4. **Jalankan (Pterodactyl / Linux / Windows)**
   Startup command Pterodactyl:
   ```bash
   if [[ -d .git ]] && [[ 1 == "1" ]]; then git pull; fi; cargo run --release
   ```
