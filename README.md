# Discord Always-On Voice Bot (Rust)

Bot Discord ultra-ringan berbasis Rust murni (Gateway v10 + Voice Gateway v8 + UDP IP Discovery + DAVE E2EE) yang dioptimalkan untuk hosting gratis berspesifikasi kecil seperti **Pterodactyl 512 MB RAM / 1 GB Disk / watchdog CPU**.

## Arsitektur Build Terpisah (Anti-CPU Tinggi di Panel)
Agar perintah `if [[ -d .git ]] && [[ 1 == "1" ]]; then git pull; fi; cargo run --release` tidak memicu watchdog CPU tinggi saat compile ratusan crate di server hosting:
- **GitHub Actions (`.github/workflows/release-bot.yml`)** meng-compile binary Linux statis (`x86_64` & `aarch64` musl) dari folder `bot/` secara otomatis setiap ada push ke `main`, lalu mempublikasikannya ke GitHub Release `latest-bin`.
- **Root crate (`Cargo.toml` + `src/main.rs`)** adalah launcher **0 dependensi** yang selesai di-compile dalam **< 1 detik** di server:
  1. Mengecek apakah binary `.bin/kei-bot` sudah ada dan hash SHA-256-nya sudah cocok dengan rilis terbaru.
  2. Jika sudah ada & cocok → langsung menjalankan bot tanpa compile atau download ulang.
  3. Jika belum ada / ada update baru → mengunduh binary jadi (~4–6 MB) lalu langsung menjalankannya dengan `exec`.

## Cara Setup
1. Isi `.env` (salin dari `.env.example`) atau Environment Variables di panel:
   - `DISCORD_TOKEN`
   - `GUILD_ID`
   - `VOICE_CHANNEL_ID`
   - `SELF_MUTE` (opsional, default `true`)
   - `SELF_DEAF` (opsional, default `true`)
2. Jalankan dengan startup command Pterodactyl:
   ```bash
   if [[ -d .git ]] && [[ 1 == "1" ]]; then git pull; fi; cargo run --release
   ```
