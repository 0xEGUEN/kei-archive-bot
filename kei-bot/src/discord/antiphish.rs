use std::sync::Arc;

use reqwest::Client;
use serde_json::{json, Value};

use crate::{
    antiphish::{compute_dhash64, format_hash_hex, vision, AntiPhishAction},
    discord::{
        admin::user_is_owner_or_admin_message,
        rest::{
            edit_original_interaction, send_channel_reply, send_interaction_callback,
            user_is_owner_or_admin,
        },
        ui_embeds::bot_author,
    },
    moderation_tools::{ban_member, kick_member, set_member_timeout},
    state::AppState,
};

const MOD_PERM_MASK: u64 = (1 << 1) | (1 << 2) | (1 << 3) | (1 << 40);

fn user_can_handle_alert(state: &AppState, interaction: &Value) -> bool {
    if user_is_owner_or_admin(state, interaction) {
        return true;
    }
    interaction
        .pointer("/member/permissions")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok())
        .map(|p| (p & MOD_PERM_MASK) != 0)
        .unwrap_or(false)
}

fn get_option_str<'a>(interaction: &'a Value, name: &str) -> Option<&'a str> {
    interaction
        .pointer("/data/options")
        .and_then(Value::as_array)?
        .iter()
        .find(|o| o.get("name").and_then(Value::as_str) == Some(name))
        .and_then(|o| o.get("value").and_then(Value::as_str))
}

pub fn build_antiphish_panel(state: &AppState, notice: Option<&str>) -> Value {
    let (
        enabled,
        ai_vision,
        strict_scan,
        dm_notify,
        action_label,
        hash_count,
        blocked_total,
        log_ch,
        whitelist,
        recent_incidents,
    ) = match state.antiphish.read() {
        Ok(s) => (
            s.enabled,
            s.ai_vision_enabled,
            s.strict_scan,
            s.dm_notify,
            s.action.label(s.timeout_secs),
            s.hashes.len(),
            s.blocked_total,
            s.log_channel_id,
            s.whitelist_channels.clone(),
            s.incidents.iter().take(3).cloned().collect::<Vec<_>>(),
        ),
        Err(_) => (
            true,
            true,
            false,
            true,
            "Timeout (1 jam)".to_string(),
            0,
            0,
            None,
            Vec::new(),
            Vec::new(),
        ),
    };

    let has_ai_key = state.config.ai.api_key.is_some();
    let ai_status = if !has_ai_key {
        "⚠️ Nonaktif (`AI_API_KEY` belum diisi)"
    } else if ai_vision {
        "🟢 Aktif (deteksi varian baru di channel #1)"
    } else {
        "⏸️ Dimatikan"
    };

    let log_str = log_ch
        .map(|id| format!("<#{id}>"))
        .unwrap_or_else(|| "*Otomatis di channel kejadian*".to_string());

    let wl_str = if whitelist.is_empty() {
        "*Tidak ada*".to_string()
    } else {
        whitelist
            .iter()
            .take(6)
            .map(|c| format!("<#{c}>"))
            .collect::<Vec<_>>()
            .join(", ")
    };

    let base_desc = concat!(
        "Proteksi 3 lapis untuk menghentikan serangan **gambar phishing (MrBeast / Crypto Casino / Steam)** ",
        "dan akun kena hack yang menyebar ke banyak channel sekaligus.\n",
        "> Tips: pakai `/antiphish sample_image:<gambar>` atau reply gambar scam dengan `@Bot blacklistimg` untuk langsung memblokir pola gambar."
    );

    let (description, color) = match notice {
        Some(msg) => (format!("✅ **{msg}**\n\n{base_desc}"), 0x2ECC71u32),
        None => (
            base_desc.to_string(),
            if enabled { 0x5865F2u32 } else { 0x95A5A6u32 },
        ),
    };

    let mut fields = vec![
        json!({
            "name": "🛡️ Status & Aksi",
            "value": format!(
                "Proteksi: {}\nAksi: **`{action_label}`**\nTotal Diblokir: `{blocked_total}` insiden",
                if enabled { "🟢 **AKTIF**" } else { "🔴 **NONAKTIF**" }
            ),
            "inline": true
        }),
        json!({
            "name": "🧠 Mesin Deteksi 3 Lapis",
            "value": format!(
                "1. Spray Lintas Channel: 🟢 `<5ms`\n2. Database `dHash`: **`{hash_count}`** pola\n3. AI Vision: {ai_status}"
            ),
            "inline": true
        }),
        json!({
            "name": "⚙️ Mode & Channel",
            "value": format!(
                "Mode Scan: `{}` • DM Korban: `{}`\nLog Alert: {log_str}\nWhitelist: {wl_str}",
                if strict_scan { "Ketat (Semua Gambar)" } else { "Hemat Kuota (Cerdas)" },
                if dm_notify { "ON" } else { "OFF" }
            ),
            "inline": false
        }),
    ];

    if !recent_incidents.is_empty() {
        let lines: Vec<String> = recent_incidents
            .iter()
            .map(|inc| {
                format!(
                    "`#{}` <@{}> — hapus `{}` pesan ({} ch) • *{}*",
                    inc.id,
                    inc.user_id,
                    inc.deleted_count,
                    inc.channel_ids.len(),
                    inc.action_taken
                )
            })
            .collect();
        fields.push(json!({
            "name": "🚨 Insiden Terbaru",
            "value": lines.join("\n"),
            "inline": false
        }));
    }

    json!({
        "embeds": [{
            "author": bot_author(state, "ANTI-PHISHING SHIELD"),
            "title": "🛡️ Anti-Phishing Gambar & Anti-Hack Spray",
            "color": color,
            "description": description,
            "fields": fields,
            "footer": { "text": "Pastikan Role Bot di atas member biasa + izin Moderate Members & Manage Messages" }
        }],
        "components": [
            {
                "type": 1,
                "components": [
                    {
                        "type": 2,
                        "style": if enabled { 3 } else { 4 },
                        "label": if enabled { "🛡️ Proteksi: ON" } else { "🛡️ Proteksi: OFF" },
                        "custom_id": "ap:toggle"
                    },
                    {
                        "type": 2,
                        "style": if ai_vision && has_ai_key { 3 } else { 2 },
                        "label": if ai_vision { "🤖 AI Vision: ON" } else { "🤖 AI Vision: OFF" },
                        "custom_id": "ap:toggle_ai"
                    },
                    {
                        "type": 2,
                        "style": 1,
                        "label": "⚡ Ganti Aksi",
                        "custom_id": "ap:cycle_action"
                    },
                    {
                        "type": 2,
                        "style": if strict_scan { 1 } else { 2 },
                        "label": if strict_scan { "🔍 Mode: Ketat" } else { "🔍 Mode: Hemat" },
                        "custom_id": "ap:toggle_strict"
                    },
                    {
                        "type": 2,
                        "style": if dm_notify { 3 } else { 2 },
                        "label": if dm_notify { "💬 DM: ON" } else { "💬 DM: OFF" },
                        "custom_id": "ap:toggle_dm"
                    }
                ]
            },
            {
                "type": 1,
                "components": [
                    {
                        "type": 2,
                        "style": 4,
                        "label": format!("🗑️ Clear Hash ({hash_count})"),
                        "custom_id": "ap:clear_hashes",
                        "disabled": hash_count == 0
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": "📺 Reset Log Ch",
                        "custom_id": "ap:clear_log",
                        "disabled": log_ch.is_none()
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": "🔃 Refresh",
                        "custom_id": "ap:refresh"
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": "🛡️ Admin Panel",
                        "custom_id": "admin:refresh"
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

pub async fn handle_antiphish_slash(
    http: &Client,
    state: &Arc<AppState>,
    interaction: &Value,
    id: &str,
    token: &str,
    username: &str,
) {
    if !user_is_owner_or_admin(state, interaction) {
        let _ = send_interaction_callback(
            http,
            id,
            token,
            json!({
                "type": 4,
                "data": {
                    "content": "🔒 Menu `/antiphish` khusus untuk Owner Bot (`OWNER_ID`) / Server Administrator.",
                    "flags": 64
                }
            }),
        )
        .await;
        return;
    }

    let log_ch_opt = get_option_str(interaction, "log_channel").and_then(|s| s.parse::<u64>().ok());
    let wl_ch_opt =
        get_option_str(interaction, "whitelist_channel").and_then(|s| s.parse::<u64>().ok());
    let sample_att_id = get_option_str(interaction, "sample_image").map(String::from);
    let label = get_option_str(interaction, "label")
        .unwrap_or("Scam Image Sample")
        .trim()
        .to_string();

    let mut notes = Vec::new();
    if let Some(cid) = log_ch_opt {
        let req_gid = interaction
            .get("guild_id")
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<u64>().ok());
        if let Ok(mut store) = state.antiphish.write() {
            store.log_channel_id = Some(cid);
            if let Some(gid) = req_gid {
                store.guild_log_channels.insert(gid, cid);
            }
            store.save();
        }
        state.log(format!("[AntiPhish] Log channel set to {cid} by {username}."));
        notes.push(format!("Log alert diatur ke <#{cid}>"));
    }
    if let Some(cid) = wl_ch_opt {
        let added = state
            .antiphish
            .write()
            .map(|mut s| s.toggle_whitelist_channel(cid))
            .unwrap_or(false);
        state.log(format!(
            "[AntiPhish] Whitelist channel {cid} -> {} by {username}.",
            if added { "ADDED" } else { "REMOVED" }
        ));
        notes.push(if added {
            format!("<#{cid}> ditambahkan ke whitelist")
        } else {
            format!("<#{cid}> dihapus dari whitelist")
        });
    }

    if let Some(att_id) = sample_att_id {
        let url_opt = interaction
            .pointer(&format!("/data/resolved/attachments/{att_id}/proxy_url"))
            .or_else(|| interaction.pointer(&format!("/data/resolved/attachments/{att_id}/url")))
            .and_then(Value::as_str)
            .map(String::from);

        if send_interaction_callback(http, id, token, json!({ "type": 5 }))
            .await
            .is_err()
        {
            return;
        }
        let app_id = state.application_id.read().ok().and_then(|g| *g).unwrap_or(0);
        if let Some(url) = url_opt {
            match vision::download_image_decoded(&url).await {
                Some(img) => match compute_dhash64(&img) {
                    Some(hash) => {
                        let (hid, inserted) = state
                            .antiphish
                            .write()
                            .map(|mut s| s.add_hash(hash, &label, username))
                            .unwrap_or((0, false));
                        let hex = format_hash_hex(hash);
                        notes.push(if inserted {
                            format!("Sampel `{label}` disimpan (dHash `#{hid}` • `{hex}`)")
                        } else {
                            format!("Pola gambar sudah ada di database (dHash `#{hid}` • `{hex}`)")
                        });
                    }
                    None => notes.push("Gambar terlalu polos/solid untuk dibuat dHash".to_string()),
                },
                None => notes.push("Gagal mengunduh/membaca gambar sampel".to_string()),
            }
        } else {
            notes.push("Lampiran gambar sampel tidak valid".to_string());
        }

        let notice = if notes.is_empty() {
            None
        } else {
            Some(notes.join(" • "))
        };
        let _ = edit_original_interaction(
            http,
            app_id,
            token,
            build_antiphish_panel(state, notice.as_deref()),
        )
        .await;
        return;
    }

    let notice = if notes.is_empty() {
        None
    } else {
        Some(notes.join(" • "))
    };
    let payload = json!({
        "type": 4,
        "data": build_antiphish_panel(state, notice.as_deref())
    });
    if let Err(err) = send_interaction_callback(http, id, token, payload).await {
        state.log_err(format!("[Discord UI] {err}"));
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn handle_antiphish_component(
    http: &Client,
    state: &Arc<AppState>,
    interaction: &Value,
    id: &str,
    token: &str,
    guild_id: Option<u64>,
    username: &str,
    custom_id: &str,
) {
    // Alert embed recovery actions (available to Owner/Admin/Moderators)
    if let Some(rest) = custom_id.strip_prefix("ap:untimeout:") {
        if !user_can_handle_alert(state, interaction) {
            reply_ephemeral(http, id, token, "🔒 Khusus Admin / Moderator.").await;
            return;
        }
        let mut parts = rest.split(':');
        let uid = parts.next().and_then(|s| s.parse::<u64>().ok());
        let target_gid = parts.next().and_then(|s| s.parse::<u64>().ok()).or(guild_id);
        let (Some(gid), Some(uid)) = (target_gid, uid) else {
            reply_ephemeral(http, id, token, "❌ Data server/user tidak valid.").await;
            return;
        };
        if let Ok(mut s) = state.antiphish.write() {
            s.clear_quarantine(gid, uid);
        }
        let reason = format!("Anti-Phish recovery oleh {username}");
        match set_member_timeout(http, state, gid, uid, None, &reason).await {
            Ok(()) => {
                state.log(format!("[AntiPhish] Untimeout user {uid} by {username}."));
                reply_ephemeral(
                    http,
                    id,
                    token,
                    &format!("✅ Timeout untuk <@{uid}> berhasil dilepas oleh **{username}**."),
                )
                .await;
            }
            Err(err) => reply_ephemeral(http, id, token, &err).await,
        }
        return;
    }

    if let Some(rest) = custom_id.strip_prefix("ap:fp:") {
        if !user_can_handle_alert(state, interaction) {
            reply_ephemeral(http, id, token, "🔒 Khusus Admin / Moderator.").await;
            return;
        }
        let parts: Vec<&str> = rest.split(':').collect();
        let (Some(fallback_gid), Some(uid), Some(inc_id)) = (
            guild_id,
            parts.first().and_then(|s| s.parse::<u64>().ok()),
            parts.get(1).and_then(|s| s.parse::<u64>().ok()),
        ) else {
            reply_ephemeral(http, id, token, "❌ Data insiden tidak valid.").await;
            return;
        };

        let fp_res = state
            .antiphish
            .write()
            .map(|mut s| s.mark_false_positive(inc_id, fallback_gid, uid))
            .unwrap_or(Err(()));

        let Ok((gid, removed_hashes)) = fp_res else {
            reply_ephemeral(
                http,
                id,
                token,
                &format!("ℹ️ Insiden `#{inc_id}` sudah pernah ditandai sebagai False Positive."),
            )
            .await;
            return;
        };

        let reason = format!("Anti-Phish False Positive #{inc_id} oleh {username}");
        let untimeout_note = match set_member_timeout(http, state, gid, uid, None, &reason).await {
            Ok(()) => "Timeout dilepas",
            Err(_) => "Timeout sudah tidak aktif / gagal dilepas",
        };
        state.log(format!(
            "[AntiPhish] False Positive #{inc_id} by {username}: removed {removed_hashes} hash(es), rolled back offense, untimeout user {uid}."
        ));
        reply_ephemeral(
            http,
            id,
            token,
            &format!(
                "♻️ **False Positive ditandai!** {untimeout_note} untuk <@{uid}>, catatan pelanggaran di-rollback, & menghapus `{removed_hashes}` hash dari insiden `#{inc_id}`."
            ),
        )
        .await;
        return;
    }

    if let Some(inc_str) = custom_id.strip_prefix("ap:learn:") {
        if !user_can_handle_alert(state, interaction) {
            reply_ephemeral(http, id, token, "🔒 Khusus Admin / Moderator.").await;
            return;
        }
        let Ok(inc_id) = inc_str.parse::<u64>() else {
            reply_ephemeral(http, id, token, "❌ ID insiden tidak valid.").await;
            return;
        };
        let res = state
            .antiphish
            .write()
            .map(|mut s| s.learn_incident_candidates(inc_id, username))
            .unwrap_or_else(|_| Err("❌ Gagal mengakses database Anti-Phishing.".to_string()));
        match res {
            Ok((added, existing)) => {
                state.log(format!(
                    "[AntiPhish] Manual learn from incident #{inc_id} by {username}: +{added} new, {existing} existing."
                ));
                reply_ephemeral(
                    http,
                    id,
                    token,
                    &format!(
                        "🧠 **Blacklist diperbarui!** Menyimpan `{added}` pola `dHash` baru dari insiden `#{inc_id}` (`{existing}` sudah ada). Gelombang spam gambar ini selanjutnya akan langsung dicegat di channel #1!"
                    ),
                )
                .await;
            }
            Err(err) => reply_ephemeral(http, id, token, &err).await,
        }
        return;
    }

    if let Some(rest) = custom_id.strip_prefix("ap:kick:") {
        if !user_can_handle_alert(state, interaction) {
            reply_ephemeral(http, id, token, "🔒 Khusus Admin / Moderator.").await;
            return;
        }
        let mut parts = rest.split(':');
        let uid = parts.next().and_then(|s| s.parse::<u64>().ok());
        let target_gid = parts.next().and_then(|s| s.parse::<u64>().ok()).or(guild_id);
        let (Some(gid), Some(uid)) = (target_gid, uid) else {
            reply_ephemeral(http, id, token, "❌ Data server/user tidak valid.").await;
            return;
        };
        let reason = format!("Anti-Phish Kick oleh {username}");
        match kick_member(http, state, gid, uid, &reason).await {
            Ok(()) => {
                state.log(format!("[AntiPhish] Kicked {uid} via alert button by {username}."));
                reply_ephemeral(
                    http,
                    id,
                    token,
                    &format!("👢 <@{uid}> berhasil di-kick oleh **{username}**."),
                )
                .await;
            }
            Err(err) => reply_ephemeral(http, id, token, &err).await,
        }
        return;
    }

    if let Some(rest) = custom_id.strip_prefix("ap:ban:") {
        if !user_can_handle_alert(state, interaction) {
            reply_ephemeral(http, id, token, "🔒 Khusus Admin / Moderator.").await;
            return;
        }
        let mut parts = rest.split(':');
        let uid = parts.next().and_then(|s| s.parse::<u64>().ok());
        let target_gid = parts.next().and_then(|s| s.parse::<u64>().ok()).or(guild_id);
        let (Some(gid), Some(uid)) = (target_gid, uid) else {
            reply_ephemeral(http, id, token, "❌ Data server/user tidak valid.").await;
            return;
        };
        let reason = format!("Anti-Phish Ban oleh {username}");
        match ban_member(http, state, gid, uid, 1, &reason).await {
            Ok(()) => {
                state.log(format!("[AntiPhish] Banned {uid} (1d purge) via alert button by {username}."));
                reply_ephemeral(
                    http,
                    id,
                    token,
                    &format!("🔨 <@{uid}> berhasil di-ban & pesan 1 hari terakhir dihapus oleh **{username}**."),
                )
                .await;
            }
            Err(err) => reply_ephemeral(http, id, token, &err).await,
        }
        return;
    }

    // Panel configuration controls (Owner / Administrator only)
    if !user_is_owner_or_admin(state, interaction) {
        reply_ephemeral(
            http,
            id,
            token,
            "🔒 Hanya Owner Bot / Server Administrator yang boleh mengubah pengaturan Anti-Phishing.",
        )
        .await;
        return;
    }

    if custom_id == "ap:open" {
        let mut data = build_antiphish_panel(state, None);
        data["flags"] = json!(64);
        let _ = send_interaction_callback(http, id, token, json!({ "type": 4, "data": data })).await;
        return;
    }

    let notice: Option<String> = match custom_id {
        "ap:toggle" => {
            let on = state
                .antiphish
                .write()
                .map(|mut s| {
                    s.enabled = !s.enabled;
                    s.save();
                    s.enabled
                })
                .unwrap_or(true);
            state.log(format!("[AntiPhish] Enabled -> {on} by {username}."));
            Some(if on {
                "Proteksi Anti-Phishing DIAKTIFKAN.".to_string()
            } else {
                "Proteksi Anti-Phishing DIMATIKAN sementara.".to_string()
            })
        }
        "ap:toggle_ai" => {
            let on = state
                .antiphish
                .write()
                .map(|mut s| {
                    s.ai_vision_enabled = !s.ai_vision_enabled;
                    s.save();
                    s.ai_vision_enabled
                })
                .unwrap_or(true);
            state.log(format!("[AntiPhish] AI Vision -> {on} by {username}."));
            Some(if on {
                "Scan AI Vision DIAKTIFKAN untuk varian gambar baru.".to_string()
            } else {
                "Scan AI Vision DIMATIKAN (hanya Lapisan 1 Spray & Lapisan 2 dHash yang aktif)."
                    .to_string()
            })
        }
        "ap:cycle_action" => {
            let label = state
                .antiphish
                .write()
                .map(|mut s| {
                    match (s.action, s.timeout_secs) {
                        (AntiPhishAction::Timeout, 0..=7200) => {
                            s.action = AntiPhishAction::Timeout;
                            s.timeout_secs = 86_400; // 24 jam
                        }
                        (AntiPhishAction::Timeout, _) => {
                            s.action = AntiPhishAction::Kick;
                        }
                        (AntiPhishAction::Kick, _) => {
                            s.action = AntiPhishAction::Ban;
                        }
                        (AntiPhishAction::Ban, _) => {
                            s.action = AntiPhishAction::DeleteOnly;
                        }
                        (AntiPhishAction::DeleteOnly, _) => {
                            s.action = AntiPhishAction::Timeout;
                            s.timeout_secs = 3600; // 1 jam
                        }
                    }
                    s.save();
                    s.action.label(s.timeout_secs)
                })
                .unwrap_or_else(|_| "Timeout (1 jam)".to_string());
            state.log(format!("[AntiPhish] Action -> {label} by {username}."));
            Some(format!("Aksi otomatis diubah menjadi: {label}."))
        }
        "ap:toggle_strict" => {
            let strict = state
                .antiphish
                .write()
                .map(|mut s| {
                    s.strict_scan = !s.strict_scan;
                    s.save();
                    s.strict_scan
                })
                .unwrap_or(false);
            state.log(format!("[AntiPhish] Strict scan -> {strict} by {username}."));
            Some(if strict {
                "Mode Ketat aktif: semua gambar dari non-admin akan diperiksa dHash & AI Vision."
                    .to_string()
            } else {
                "Mode Hemat Kuota aktif: AI Vision hanya dipanggil saat pola curiga (3–4 gambar / mass mention / hint scam)."
                    .to_string()
            })
        }
        "ap:toggle_dm" => {
            let on = state
                .antiphish
                .write()
                .map(|mut s| {
                    s.dm_notify = !s.dm_notify;
                    s.save();
                    s.dm_notify
                })
                .unwrap_or(true);
            Some(if on {
                "DM peringatan keamanan ke korban DIAKTIFKAN.".to_string()
            } else {
                "DM peringatan ke korban DIMATIKAN.".to_string()
            })
        }
        "ap:clear_hashes" => {
            let n = state
                .antiphish
                .write()
                .map(|mut s| s.clear_all_hashes())
                .unwrap_or(0);
            state.log(format!("[AntiPhish] Cleared {n} dHash(es) by {username}."));
            Some(format!("Menghapus {n} pola dHash dari database lokal."))
        }
        "ap:clear_log" => {
            if let Ok(mut s) = state.antiphish.write() {
                s.log_channel_id = None;
                s.save();
            }
            Some("Log channel direset (alert akan muncul di channel kejadian).".to_string())
        }
        "ap:refresh" => None,
        _ => return,
    };

    let payload = json!({
        "type": 7,
        "data": build_antiphish_panel(state, notice.as_deref())
    });
    if let Err(err) = send_interaction_callback(http, id, token, payload).await {
        state.log_err(format!("[Discord UI] {err}"));
    }
}

async fn reply_ephemeral(http: &Client, id: &str, token: &str, msg: &str) {
    let _ = send_interaction_callback(
        http,
        id,
        token,
        json!({ "type": 4, "data": { "content": msg, "flags": 64 } }),
    )
    .await;
}

#[allow(clippy::too_many_arguments)]
pub async fn handle_antiphish_mention(
    http: &Client,
    state: &Arc<AppState>,
    guild_id: u64,
    channel_id: &str,
    message_id: Option<&str>,
    msg: &Value,
    author_name: &str,
    cleaned: &str,
    cleaned_lower: &str,
) -> bool {
    if matches!(
        cleaned_lower,
        "antiphish" | "antiphishing" | "antiscam" | "phish"
    ) {
        if !user_is_owner_or_admin_message(state, guild_id, msg) {
            send_channel_reply(
                http,
                state,
                channel_id,
                message_id,
                json!({ "content": "🔒 Menu Anti-Phishing khusus untuk Owner Bot / Server Administrator." }),
            )
            .await;
            return true;
        }
        send_channel_reply(
            http,
            state,
            channel_id,
            message_id,
            build_antiphish_panel(state, None),
        )
        .await;
        return true;
    }

    let is_blacklist_cmd = cleaned_lower == "blacklistimg"
        || cleaned_lower == "blockimg"
        || cleaned_lower.starts_with("blacklistimg ")
        || cleaned_lower.starts_with("blockimg ");
    if !is_blacklist_cmd {
        return false;
    }

    if !user_is_owner_or_admin_message(state, guild_id, msg) {
        send_channel_reply(
            http,
            state,
            channel_id,
            message_id,
            json!({ "content": "🔒 Hanya Owner Bot / Server Administrator yang boleh menambah gambar ke blacklist Anti-Phishing." }),
        )
        .await;
        return true;
    }

    let label = cleaned
        .split_once(' ')
        .map(|(_, rest)| rest.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or("Scam Image Blacklist");

    let mut urls: Vec<String> = Vec::new();
    for m in [Some(msg), msg.get("referenced_message")]
        .into_iter()
        .flatten()
    {
        if let Some(atts) = m.get("attachments").and_then(Value::as_array) {
            for att in atts {
                if let Some(u) = att
                    .get("proxy_url")
                    .or_else(|| att.get("url"))
                    .and_then(Value::as_str)
                {
                    if u.starts_with("https://") && !urls.iter().any(|x| x == u) {
                        urls.push(u.to_string());
                        if urls.len() >= 4 {
                            break;
                        }
                    }
                }
            }
        }
    }

    if urls.is_empty() {
        send_channel_reply(
            http,
            state,
            channel_id,
            message_id,
            json!({
                "content": "❌ Lampirkan gambar atau **reply pesan berisi gambar scam** lalu ketik `@Bot blacklistimg [label]`."
            }),
        )
        .await;
        return true;
    }

    let mut added = 0usize;
    let mut existing = 0usize;
    for url in &urls {
        if let Some(img) = vision::download_image_decoded(url).await {
            if let Some(hash) = compute_dhash64(&img) {
                let inserted = state
                    .antiphish
                    .write()
                    .map(|mut s| s.add_hash(hash, label, author_name).1)
                    .unwrap_or(false);
                if inserted {
                    added += 1;
                } else {
                    existing += 1;
                }
            }
        }
    }

    let summary = format!(
        "Diproses {} gambar: `{added}` pola dHash baru disimpan (`{label}`), `{existing}` sudah ada di database.",
        urls.len()
    );
    state.log(format!("[AntiPhish] Manual blacklist by {author_name}: {summary}"));
    send_channel_reply(
        http,
        state,
        channel_id,
        message_id,
        build_antiphish_panel(state, Some(&summary)),
    )
    .await;
    true
}
