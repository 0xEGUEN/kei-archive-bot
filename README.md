# Discord Always-On Voice Bot (Rust)

Bot Discord ringan berbasis Rust (`serenity` + `songbird` dengan dukungan protokol voice DAVE) untuk stay 24/7 di satu voice channel tertentu, lengkap dengan auto-reconnect jika koneksi terputus atau bot dikeluarkan/dipindah dari voice channel.

## Fitur
- Otomatis join voice channel saat bot online.
- Auto-reconnect dengan backoff (`5s` sampai `60s`) saat koneksi voice terputus atau bot di-kick/dipindah dari channel.
- Default `selfMute` & `selfDeaf` aktif (bisa diatur di `.env`).
- Graceful shutdown saat menekan `Ctrl+C`.

## Prasyarat
- Rust toolchain (`rustup` + `cargo`, sudah dikonfigurasi dengan `stable-x86_64-pc-windows-gnu` + WinLibs GCC/CMake).

## Cara Setup

1. **Buat Bot di Discord Developer Portal**
   - Buka https://discord.com/developers/applications dan klik **New Application**.
   - Masuk ke menu **Bot** -> salin **Token** (klik *Reset Token* jika belum ada).
   - Masuk ke menu **OAuth2** -> **URL Generator**:
     - Centang scope: `bot`
     - Centang Bot Permissions: `View Channels` dan `Connect`
   - Buka URL yang dihasilkan untuk invite bot ke server Discord kamu.

2. **Ambil `GUILD_ID` dan `VOICE_CHANNEL_ID`**
   - Di aplikasi Discord, buka **Settings** -> **Advanced** -> aktifkan **Developer Mode**.
   - Klik kanan nama server kamu -> **Copy Server ID** (`GUILD_ID`).
   - Klik kanan voice channel tujuan -> **Copy Channel ID** (`VOICE_CHANNEL_ID`).

3. **Konfigurasi `.env`**
   Salin `.env.example` menjadi `.env`:
   ```powershell
   Copy-Item .env.example .env
   ```
   Lalu isi token dan ID di dalam file `.env`.

4. **Build & Jalankan Bot**
   ```powershell
   cargo run --release
   ```
   Atau untuk mode development:
   ```powershell
   cargo run
   ```
