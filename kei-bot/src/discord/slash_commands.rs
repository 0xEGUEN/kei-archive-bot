use std::{sync::Arc, time::Duration};

use reqwest::Client;
use serde_json::{json, Value};

use crate::{discord::rest::DISCORD_API, state::AppState};

pub fn guild_commands_schema() -> Value {
    json!([
        {
            "name": "voice",
            "description": "Buka menu kontrol Always-On Voice & Music Bot",
            "type": 1
        },
        {
            "name": "leave",
            "description": "Keluarkan bot dari voice channel & hentikan musik",
            "type": 1
        },
        {
            "name": "play",
            "description": "Putar musik dari judul, YouTube, YouTube Music, atau Spotify",
            "type": 1,
            "options": [
                {
                    "name": "query",
                    "description": "Judul lagu, link YouTube / YouTube Music, atau link Spotify",
                    "type": 3,
                    "required": true
                }
            ]
        },
        {
            "name": "skip",
            "description": "Lewati lagu yang sedang diputar",
            "type": 1
        },
        {
            "name": "stop",
            "description": "Hentikan musik & kosongkan antrean (tetap stay di voice)",
            "type": 1
        },
        {
            "name": "queue",
            "description": "Lihat lagu yang sedang diputar & antrean musik",
            "type": 1
        },
        {
            "name": "search",
            "description": "Cari lagu dan pilih dari 5 hasil terbaik (YouTube / SoundCloud)",
            "type": 1,
            "options": [
                {
                    "name": "query",
                    "description": "Judul lagu atau artis yang ingin dicari",
                    "type": 3,
                    "required": true
                }
            ]
        },
        {
            "name": "lyrics",
            "description": "Tampilkan lirik lagu yang sedang diputar atau berdasarkan judul",
            "type": 1,
            "options": [
                {
                    "name": "query",
                    "description": "Judul lagu (kosongkan untuk lagu yang sedang diputar)",
                    "type": 3,
                    "required": false
                }
            ]
        },
        {
            "name": "seek",
            "description": "Lompat ke durasi tertentu (contoh: 1:30, 90, +15, -15)",
            "type": 1,
            "options": [
                {
                    "name": "time",
                    "description": "Waktu tujuan (contoh: 1:30, 90, +15, -15)",
                    "type": 3,
                    "required": true
                }
            ]
        },
        {
            "name": "playlist",
            "description": "Kelola & putar playlist favorit yang tersimpan permanen",
            "type": 1,
            "options": [
                {
                    "name": "action",
                    "description": "Aksi playlist (default: buka panel daftar)",
                    "type": 3,
                    "required": false,
                    "choices": [
                        { "name": "Buka Panel / Daftar", "value": "list" },
                        { "name": "Simpan Antrean Saat Ini", "value": "save" },
                        { "name": "Putar Playlist Tersimpan", "value": "load" },
                        { "name": "Hapus Playlist", "value": "delete" }
                    ]
                },
                {
                    "name": "name",
                    "description": "Nama playlist (wajib untuk save / load / delete)",
                    "type": 3,
                    "required": false
                }
            ]
        },
        {
            "name": "timer",
            "description": "Pasang Sleep Timer (otomatis stop musik / keluar voice)",
            "type": 1,
            "options": [
                {
                    "name": "minutes",
                    "description": "Durasi dalam menit (1–480, kosongkan untuk buka panel tombol cepat)",
                    "type": 4,
                    "required": false,
                    "min_value": 1,
                    "max_value": 480
                },
                {
                    "name": "action",
                    "description": "Aksi saat timer habis (default: leave)",
                    "type": 3,
                    "required": false,
                    "choices": [
                        { "name": "Keluar Voice & Stop Musik", "value": "leave" },
                        { "name": "Stop Musik (Tetap di Voice)", "value": "stop" },
                        { "name": "Batalkan Timer Aktif", "value": "cancel" }
                    ]
                }
            ]
        },
        {
            "name": "settings",
            "description": "[Admin/Owner] Atur Public Controls, 24/7 vs Auto-Leave, & Volume Default",
            "type": 1
        },
        {
            "name": "admin",
            "description": "[Admin/Owner] Buka Admin Panel (Reset Cache, Filter Audio & Volume Default)",
            "type": 1
        },
        {
            "name": "info",
            "description": "Lihat statistik bot (ping, uptime, node, server) & tombol Invite",
            "type": 1
        },
        {
            "name": "status",
            "description": "[Admin/Owner] Ubah custom status bot (Listening to / Playing / Watching)",
            "type": 1,
            "options": [
                {
                    "name": "text",
                    "description": "Teks status (contoh: /voice | /play atau m!help)",
                    "type": 3,
                    "required": true
                },
                {
                    "name": "type",
                    "description": "Jenis aktivitas (default: Listening to)",
                    "type": 3,
                    "required": false,
                    "choices": [
                        { "name": "Listening to", "value": "listening" },
                        { "name": "Playing", "value": "playing" },
                        { "name": "Watching", "value": "watching" },
                        { "name": "Competing in", "value": "competing" },
                        { "name": "Custom", "value": "custom" }
                    ]
                },
                {
                    "name": "online",
                    "description": "Status online bot (default: online)",
                    "type": 3,
                    "required": false,
                    "choices": [
                        { "name": "Online (Hijau)", "value": "online" },
                        { "name": "Idle (Kuning)", "value": "idle" },
                        { "name": "Do Not Disturb (Merah)", "value": "dnd" },
                        { "name": "Invisible (Abu-abu)", "value": "invisible" }
                    ]
                }
            ]
        },
        {
            "name": "ai",
            "description": "Buka Menu AI Chat (status, model, memori, & tombol cepat)",
            "type": 1
        },
        {
            "name": "ask",
            "description": "Ngobrol atau tanya apa saja ke AI Chat Kei (bisa lampirkan gambar!)",
            "type": 1,
            "options": [
                {
                    "name": "prompt",
                    "description": "Pertanyaan atau obrolan untuk AI",
                    "type": 3,
                    "required": true
                },
                {
                    "name": "image",
                    "description": "Gambar/screenshot opsional untuk dibaca AI (butuh model vision)",
                    "type": 11,
                    "required": false
                }
            ]
        },
        {
            "name": "ai-reset",
            "description": "Hapus memori percakapan AI di channel ini",
            "type": 1
        },
        {
            "name": "ai-voice",
            "description": "[Dev] Buka menu & toggle Voice AI Chat di Voice Channel (Dalam Pengembangan)",
            "type": 1
        },
        {
            "name": "gif",
            "description": "Cari dan kirim GIF dari Tenor / fallback anime GIF",
            "type": 1,
            "options": [
                {
                    "name": "query",
                    "description": "Kata kunci GIF (contoh: anime wave, cat vibing, ngakak)",
                    "type": 3,
                    "required": true
                }
            ]
        },
        {
            "name": "image",
            "description": "Cari dan kirim gambar / foto dari Pinterest atau Web Images",
            "type": 1,
            "options": [
                {
                    "name": "query",
                    "description": "Kata kunci gambar (contoh: anime aesthetic, sunset beach)",
                    "type": 3,
                    "required": true
                },
                {
                    "name": "source",
                    "description": "Prioritas sumber gambar (default: Auto / Pinterest + Web)",
                    "type": 3,
                    "required": false,
                    "choices": [
                        { "name": "Auto (Pinterest + Web)", "value": "auto" },
                        { "name": "Pinterest (i.pinimg.com)", "value": "pinterest" }
                    ]
                }
            ]
        },
        {
            "name": "kick",
            "description": "[Mod] Keluarkan member dari server",
            "type": 1,
            "default_member_permissions": "2",
            "options": [
                {
                    "name": "user",
                    "description": "Member yang akan di-kick",
                    "type": 6,
                    "required": true
                },
                {
                    "name": "reason",
                    "description": "Alasan kick (opsional)",
                    "type": 3,
                    "required": false
                }
            ]
        },
        {
            "name": "ban",
            "description": "[Mod] Ban permanen member dari server",
            "type": 1,
            "default_member_permissions": "4",
            "options": [
                {
                    "name": "user",
                    "description": "Member yang akan di-ban",
                    "type": 6,
                    "required": true
                },
                {
                    "name": "reason",
                    "description": "Alasan ban (opsional)",
                    "type": 3,
                    "required": false
                },
                {
                    "name": "delete_days",
                    "description": "Hapus riwayat chat user (0–7 hari terakhir)",
                    "type": 4,
                    "required": false,
                    "min_value": 0,
                    "max_value": 7
                }
            ]
        },
        {
            "name": "unban",
            "description": "[Mod] Cabut ban user berdasarkan User ID",
            "type": 1,
            "default_member_permissions": "4",
            "options": [
                {
                    "name": "user_id",
                    "description": "Discord User ID yang akan di-unban (angka)",
                    "type": 3,
                    "required": true
                },
                {
                    "name": "reason",
                    "description": "Alasan unban (opsional)",
                    "type": 3,
                    "required": false
                }
            ]
        },
        {
            "name": "timeout",
            "description": "[Mod] Mute/timeout member sementara (contoh: 10m, 1h, 1d)",
            "type": 1,
            "default_member_permissions": "1099511627776",
            "options": [
                {
                    "name": "user",
                    "description": "Member yang akan di-timeout",
                    "type": 6,
                    "required": true
                },
                {
                    "name": "duration",
                    "description": "Durasi (contoh: 30s, 10m, 2h, 1d, 1w — maks 28d)",
                    "type": 3,
                    "required": true
                },
                {
                    "name": "reason",
                    "description": "Alasan timeout (opsional)",
                    "type": 3,
                    "required": false
                }
            ]
        },
        {
            "name": "untimeout",
            "description": "[Mod] Lepaskan timeout/mute dari member",
            "type": 1,
            "default_member_permissions": "1099511627776",
            "options": [
                {
                    "name": "user",
                    "description": "Member yang akan dilepas timeout-nya",
                    "type": 6,
                    "required": true
                },
                {
                    "name": "reason",
                    "description": "Alasan melepas timeout (opsional)",
                    "type": 3,
                    "required": false
                }
            ]
        },
        {
            "name": "warn",
            "description": "[Mod] Beri peringatan (warn) tertulis ke member",
            "type": 1,
            "default_member_permissions": "1099511627776",
            "options": [
                {
                    "name": "user",
                    "description": "Member yang akan di-warn",
                    "type": 6,
                    "required": true
                },
                {
                    "name": "reason",
                    "description": "Alasan peringatan",
                    "type": 3,
                    "required": true
                }
            ]
        },
        {
            "name": "warnings",
            "description": "[Mod] Lihat & kelola daftar peringatan (warn) seorang member",
            "type": 1,
            "default_member_permissions": "1099511627776",
            "options": [
                {
                    "name": "user",
                    "description": "Member yang ingin dicek catatan warn-nya",
                    "type": 6,
                    "required": true
                }
            ]
        },
        {
            "name": "purge",
            "description": "[Mod] Hapus sejumlah pesan terakhir di channel ini (1-100)",
            "type": 1,
            "default_member_permissions": "8192",
            "options": [
                {
                    "name": "jumlah",
                    "description": "Jumlah pesan yang akan dihapus (1-100)",
                    "type": 4,
                    "min_value": 1,
                    "max_value": 100,
                    "required": true
                },
                {
                    "name": "user",
                    "description": "Opsional: hanya hapus pesan dari member ini",
                    "type": 6,
                    "required": false
                }
            ]
        },
        {
            "name": "setavatar",
            "description": "[Owner] Ubah atau reset foto profil (avatar) bot",
            "type": 1,
            "default_member_permissions": "8",
            "options": [
                {
                    "name": "gambar",
                    "description": "Upload gambar PNG / JPG / GIF",
                    "type": 11,
                    "required": false
                },
                {
                    "name": "url",
                    "description": "Atau tempel link gambar HTTPS (PNG / JPG / GIF)",
                    "type": 3,
                    "required": false
                },
                {
                    "name": "reset",
                    "description": "Set True untuk reset avatar ke default Discord",
                    "type": 5,
                    "required": false
                }
            ]
        },
        {
            "name": "game",
            "description": "Main Game Party & Otak bareng 1 channel (Trivia, Bom Angka, Tebak Kata, Tebak Lagu)",
            "type": 1,
            "options": [
                {
                    "name": "pilih",
                    "description": "Langsung buka game tertentu (kosongkan untuk Game Hub)",
                    "type": 3,
                    "required": false,
                    "choices": [
                        { "name": "🎮 Game Hub (Semua Menu)", "value": "hub" },
                        { "name": "❓ Kuis Trivia Pilihan Ganda", "value": "trivia" },
                        { "name": "🤖 Kuis Trivia AI (Soal Baru)", "value": "trivia_ai" },
                        { "name": "💣 Bom Angka (1-100)", "value": "bomb" },
                        { "name": "🔤 Tebak Kata Acak", "value": "scramble" },
                        { "name": "🎵 Tebak Lagu (Music Quiz)", "value": "music" },
                        { "name": "🏆 Leaderboard Server", "value": "leaderboard" }
                    ]
                }
            ]
        },
        {
            "name": "antiphish",
            "description": "[Admin/Owner] Panel Anti-Phishing Gambar (Anti-MrBeast / Hacked Spray)",
            "type": 1,
            "default_member_permissions": "8",
            "options": [
                {
                    "name": "log_channel",
                    "description": "Set channel log alert khusus Anti-Phishing",
                    "type": 7,
                    "channel_types": [0, 5],
                    "required": false
                },
                {
                    "name": "whitelist_channel",
                    "description": "Tambah / hapus channel dari daftar whitelist Anti-Phishing",
                    "type": 7,
                    "channel_types": [0, 5],
                    "required": false
                },
                {
                    "name": "sample_image",
                    "description": "Upload sampel gambar scam (misal MrBeast) untuk langsung masuk blacklist dHash",
                    "type": 11,
                    "required": false
                },
                {
                    "name": "label",
                    "description": "Label nama sampel scam (contoh: MrBeast Crypto Casino)",
                    "type": 3,
                    "required": false
                }
            ]
        },
        {
            "name": "node",
            "description": "Cek status server audio Lavalink & pindah/tambah node",
            "type": 1
        },
        {
            "name": "help",
            "description": "Buka daftar semua menu & perintah bot (per halaman)",
            "type": 1
        }
    ])
}

async fn put_json_with_retry(
    http: &Client,
    token: &str,
    url: &str,
    body: &Value,
) -> Result<reqwest::Response, String> {
    for attempt in 0..3 {
        let resp = http
            .put(url)
            .header("Authorization", format!("Bot {token}"))
            .json(body)
            .send()
            .await
            .map_err(|e| format!("HTTP error: {e}"))?;

        if resp.status().as_u16() == 429 && attempt < 2 {
            let wait_secs = resp
                .json::<Value>()
                .await
                .ok()
                .and_then(|v| v.get("retry_after").and_then(Value::as_f64))
                .unwrap_or(2.0)
                .clamp(0.5, 10.0);
            tokio::time::sleep(Duration::from_secs_f64(wait_secs + 0.2)).await;
            continue;
        }

        return Ok(resp);
    }

    Err("Rate limited after retries".to_string())
}

pub async fn clear_global_commands(
    http: &Client,
    state: &Arc<AppState>,
    app_id: u64,
) -> Result<(), String> {
    let url = format!("{DISCORD_API}/applications/{app_id}/commands");
    let resp = put_json_with_retry(http, &state.config.token, &url, &json!([])).await?;

    if resp.status().is_success() {
        state.log("[Discord UI] Cleared stale global slash commands.");
        Ok(())
    } else {
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        Err(format!("Clear global commands failed ({status}): {text}"))
    }
}

pub async fn register_guild_commands(
    http: &Client,
    state: &Arc<AppState>,
    app_id: u64,
    guild_id: u64,
) {
    let url = format!("{DISCORD_API}/applications/{app_id}/guilds/{guild_id}/commands");
    let body = guild_commands_schema();

    match put_json_with_retry(http, &state.config.token, &url, &body).await {
        Ok(resp) if resp.status().is_success() => {
            state.log(format!(
                "[Discord UI] Synced all 34 slash commands on guild {guild_id}."
            ));
        }
        Ok(resp) => {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            state.log_err(format!(
                "[Discord UI] Failed to register commands on {guild_id} ({status}): {text}"
            ));
        }
        Err(err) => {
            state.log_err(format!("[Discord UI] Error registering commands: {err}"));
        }
    }
}

pub async fn reset_and_resync_commands(
    http: &Client,
    state: &Arc<AppState>,
    only_guild: Option<u64>,
) -> Result<usize, String> {
    let app_id = state
        .application_id
        .read()
        .ok()
        .and_then(|g| *g)
        .ok_or_else(|| "Application ID belum tersedia (bot belum login).".to_string())?;

    if let Err(err) = clear_global_commands(http, state, app_id).await {
        state.log_err(format!("[Discord UI] {err}"));
    }

    let guild_ids: Vec<u64> = match only_guild {
        Some(gid) => vec![gid],
        None => state
            .guild_names
            .read()
            .map(|m| m.keys().copied().collect())
            .unwrap_or_default(),
    };

    if guild_ids.is_empty() {
        return Err("Bot belum terdeteksi di server manapun.".to_string());
    }

    let body = guild_commands_schema();
    let mut synced = 0usize;
    let mut last_err: Option<String> = None;

    for gid in guild_ids {
        let url = format!("{DISCORD_API}/applications/{app_id}/guilds/{gid}/commands");
        match put_json_with_retry(http, &state.config.token, &url, &body).await {
            Ok(resp) if resp.status().is_success() => {
                synced += 1;
                state.log(format!(
                    "[Discord UI] Atomic bulk-synced all slash commands on guild {gid}."
                ));
            }
            Ok(resp) => {
                let status = resp.status();
                let text = resp.text().await.unwrap_or_default();
                let msg = format!("Guild {gid} gagal ({status}): {text}");
                state.log_err(format!("[Discord UI] {msg}"));
                last_err = Some(msg);
            }
            Err(err) => {
                let msg = format!("Guild {gid} error: {err}");
                state.log_err(format!("[Discord UI] {msg}"));
                last_err = Some(msg);
            }
        }
    }

    if synced == 0 {
        if let Some(err) = last_err {
            return Err(err);
        }
    }

    Ok(synced)
}
