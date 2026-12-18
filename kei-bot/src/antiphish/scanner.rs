use std::{
    collections::HashSet,
    sync::Arc,
    time::{Duration, Instant},
};

use futures_util::future::join_all;
use reqwest::Client;
use serde_json::{json, Value};

use crate::{
    antiphish::{
        compute_dhash64,
        vision::{self, VISION_MIN_CONFIDENCE},
        AntiPhishAction, AntiPhishStore, TrackedImageMsg,
    },
    discord::{
        ai::display_name_from_msg,
        rest::{
            delete_discord_message, open_dm_channel, send_channel_message_checked,
            PERM_MANAGE_MESSAGES,
        },
        ui_embeds::bot_author,
    },
    moderation_tools::{
        ban_member, format_duration_human, kick_member, now_unix_secs, set_member_timeout,
        unix_to_iso8601_utc,
    },
    state::AppState,
};

// Exempt staff permissions: KICK(1) | BAN(2) | ADMIN(3) | MANAGE_GUILD(5) | MANAGE_MESSAGES(13) | MODERATE(40)
const STAFF_EXEMPT_PERMS: u64 =
    (1 << 1) | (1 << 2) | (1 << 3) | (1 << 5) | PERM_MANAGE_MESSAGES | (1 << 40);

const MULTI_IMAGE_SPRAY_WINDOW_SECS: u64 = 25;
const GENERAL_IMAGE_SPRAY_WINDOW_SECS: u64 = 35;
const VISION_USER_COOLDOWN_SECS: u64 = 12;

fn is_staff_or_owner_message(state: &AppState, guild_id: u64, user_id: u64, msg: &Value) -> bool {
    if state.is_bot_owner(Some(user_id)) {
        return true;
    }
    if let Ok(owners) = state.guild_owners.read() {
        if owners.get(&guild_id).copied() == Some(user_id) {
            return true;
        }
    }
    let Ok(all_roles) = state.guild_roles.read() else {
        return false;
    };
    let Some(guild_role_map) = all_roles.get(&guild_id) else {
        return false;
    };
    let mut effective_perms = guild_role_map.get(&guild_id).copied().unwrap_or(0);
    if let Some(member_roles) = msg.pointer("/member/roles").and_then(Value::as_array) {
        for r in member_roles {
            if let Some(rid) = r.as_str().and_then(|s| s.parse::<u64>().ok()) {
                if let Some(&rp) = guild_role_map.get(&rid) {
                    effective_perms |= rp;
                }
            }
        }
    }
    (effective_perms & STAFF_EXEMPT_PERMS) != 0
}

fn is_image_attachment(att: &Value) -> bool {
    if let Some(ct) = att.get("content_type").and_then(Value::as_str) {
        if ct.to_ascii_lowercase().starts_with("image/") {
            return true;
        }
    }
    if let Some(name) = att.get("filename").and_then(Value::as_str) {
        let lower = name.to_ascii_lowercase();
        if lower.ends_with(".png")
            || lower.ends_with(".jpg")
            || lower.ends_with(".jpeg")
            || lower.ends_with(".webp")
            || lower.ends_with(".gif")
        {
            return true;
        }
    }
    false
}

fn extract_image_attachments(msg: &Value) -> (Vec<String>, Vec<u64>) {
    let mut urls = Vec::new();
    let mut sizes = Vec::new();
    if let Some(atts) = msg.get("attachments").and_then(Value::as_array) {
        for att in atts {
            if !is_image_attachment(att) {
                continue;
            }
            if let Some(u) = att
                .get("proxy_url")
                .or_else(|| att.get("url"))
                .and_then(Value::as_str)
            {
                if u.starts_with("https://") && !urls.iter().any(|x| x == u) {
                    urls.push(u.to_string());
                    if let Some(sz) = att.get("size").and_then(Value::as_u64) {
                        if sz > 0 {
                            sizes.push(sz);
                        }
                    }
                    if urls.len() >= 4 {
                        break;
                    }
                }
            }
        }
    }
    (urls, sizes)
}

fn strip_mentions_len(text: &str) -> usize {
    let mut cleaned = text.to_string();
    for pat in ["@everyone", "@here"] {
        cleaned = cleaned.replace(pat, " ");
    }
    cleaned
        .split_whitespace()
        .filter(|tok| !(tok.starts_with("<@") && tok.ends_with('>')))
        .map(|tok| tok.chars().count() + 1)
        .sum()
}

fn has_scam_hint_word(text: &str) -> bool {
    let low = text.to_ascii_lowercase();
    const HINTS: &[&str] = &[
        "mrbeast",
        "mr beast",
        "giveaway",
        "crypto",
        "casino",
        "bonus",
        "promo",
        "withdraw",
        "claim",
        "steam",
        "nitro",
        "airdrop",
        "gift card",
        "giftcard",
        "free $",
        "free 50",
        "usdt",
        "usdc",
        "btc",
        "rakeback",
    ];
    HINTS.iter().any(|k| low.contains(k))
}

pub fn is_suspicious_image_drop(image_count: usize, has_mass_mention: bool, content: &str) -> bool {
    if image_count == 0 {
        return false;
    }
    let clean_len = strip_mentions_len(content);
    // Classic 3-4 image MrBeast/Crypto casino grid with empty/short text or mass mention
    if image_count >= 3 && (clean_len <= 100 || has_mass_mention) {
        return true;
    }
    // 2+ images combined with @everyone/@here or scam keywords
    if image_count >= 2 && (has_mass_mention || has_scam_hint_word(content)) {
        return true;
    }
    // Single image with both mass mention and scam hint
    if has_mass_mention && has_scam_hint_word(content) {
        return true;
    }
    false
}

/// Checks if a user's recent image messages indicate a cross-channel hacked-account spray attack.
/// Distinguishes identical file sprays (hacked scripts looping channels) from normal users posting different photos.
pub fn detect_cross_channel_spray(recent: &[TrackedImageMsg], now: Instant) -> Option<String> {
    let mut multi_img_channels = HashSet::new();
    let mut mass_mention_channels = HashSet::new();
    let mut all_img_channels = HashSet::new();
    let mut size_to_channels: std::collections::HashMap<u64, HashSet<u64>> =
        std::collections::HashMap::new();

    for item in recent {
        let age = now.saturating_duration_since(item.at).as_secs();
        if age <= MULTI_IMAGE_SPRAY_WINDOW_SECS && item.image_count >= 2 {
            multi_img_channels.insert(item.channel_id);
        }
        if age <= GENERAL_IMAGE_SPRAY_WINDOW_SECS {
            all_img_channels.insert(item.channel_id);
            if item.has_mass_mention {
                mass_mention_channels.insert(item.channel_id);
            }
            for &sz in &item.file_sizes {
                if sz >= 4096 {
                    size_to_channels
                        .entry(sz)
                        .or_default()
                        .insert(item.channel_id);
                }
            }
        }
    }

    // 1. Identical image bytes sent across >= 2 channels within 35s (signature of hacked spray scripts!)
    let dup_channels = size_to_channels
        .values()
        .map(HashSet::len)
        .max()
        .unwrap_or(0);
    if dup_channels >= 2 && (multi_img_channels.len() >= 2 || dup_channels >= 3 || !mass_mention_channels.is_empty()) {
        return Some(format!(
            "Cross-Channel Duplicate Image Spray (gambar identik disebar ke {dup_channels} channel dalam {GENERAL_IMAGE_SPRAY_WINDOW_SECS} detik)"
        ));
    }

    // 2. Mass-mention (@everyone/@here) + images across >= 2 channels
    if mass_mention_channels.len() >= 2 {
        return Some(format!(
            "Cross-Channel Mass-Mention Image Spray ({} channel dengan @everyone/@here)",
            mass_mention_channels.len()
        ));
    }

    // 3. Even if hacker re-encodes every channel to different sizes: >= 3 channels of multi-image drops in 25s
    if multi_img_channels.len() >= 3 {
        return Some(format!(
            "Cross-Channel Multi-Image Flood ({} channel dalam {} detik)",
            multi_img_channels.len(),
            MULTI_IMAGE_SPRAY_WINDOW_SECS
        ));
    }

    // 4. Rapid image flood across >= 4 distinct channels within 35s
    if all_img_channels.len() >= 4 {
        return Some(format!(
            "Cross-Channel Image Flood ({} channel berbeda dalam {} detik)",
            all_img_channels.len(),
            GENERAL_IMAGE_SPRAY_WINDOW_SECS
        ));
    }
    None
}

/// Entry point called on every `MESSAGE_CREATE`.
/// Returns `true` if the message was immediately blocked/quarantined (skip normal command/AI processing).
pub async fn inspect_guild_message(http: &Client, state: &Arc<AppState>, msg: &Value) -> bool {
    if msg.pointer("/author/bot").and_then(Value::as_bool) == Some(true) {
        return false;
    }
    let Some(guild_id) = msg
        .get("guild_id")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok())
    else {
        return false;
    };
    let Some(channel_id) = msg
        .get("channel_id")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok())
    else {
        return false;
    };
    let Some(message_id) = msg
        .get("id")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok())
    else {
        return false;
    };
    let Some(user_id) = msg
        .pointer("/author/id")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok())
    else {
        return false;
    };

    // Fast check: enabled, whitelisted, or already quarantined
    let (enabled, whitelisted, quarantined, has_hashes, ai_vision_enabled, strict_scan) = {
        let Ok(mut store) = state.antiphish.write() else {
            return false;
        };
        if !store.enabled {
            return false;
        }
        let q = store.is_quarantined(guild_id, user_id);
        (
            store.enabled,
            store.is_channel_whitelisted(channel_id),
            q,
            !store.hashes.is_empty(),
            store.ai_vision_enabled,
            store.strict_scan,
        )
    };
    if !enabled {
        return false;
    }

    // If user is currently in active 45s quarantine window, immediately delete follow-up spray messages!
    if quarantined {
        let http_c = http.clone();
        let st_c = Arc::clone(state);
        tokio::spawn(async move {
            let _ = delete_discord_message(&http_c, &st_c, channel_id, message_id).await;
        });
        return true;
    }

    if whitelisted || is_staff_or_owner_message(state, guild_id, user_id, msg) {
        return false;
    }

    let (image_urls, file_sizes) = extract_image_attachments(msg);
    if image_urls.is_empty() {
        return false;
    }

    let content = msg.get("content").and_then(Value::as_str).unwrap_or("").to_string();
    let has_mass_mention = msg.get("mention_everyone").and_then(Value::as_bool) == Some(true)
        || content.contains("@everyone")
        || content.contains("@here");
    let username = display_name_from_msg(msg);
    let image_count = image_urls.len();
    let now = Instant::now();

    // Record this image message in the per-user 60-second sliding window
    let recent = {
        let Ok(mut store) = state.antiphish.write() else {
            return false;
        };
        store.record_user_image_msg(
            guild_id,
            user_id,
            TrackedImageMsg {
                channel_id,
                message_id,
                image_count,
                has_mass_mention,
                at: now,
                image_urls: image_urls.clone(),
                file_sizes,
            },
        )
    };

    // LAYER 1 (INSTANT <5ms): Cross-Channel Image Spray Detection!
    if let Some(spray_reason) = detect_cross_channel_spray(&recent, now) {
        let won_lock = state
            .antiphish
            .write()
            .map(|mut s| s.try_quarantine(guild_id, user_id))
            .unwrap_or(false);
        if won_lock {
            let http_c = http.clone();
            let st_c = Arc::clone(state);
            let mut all_urls = image_urls;
            for r in &recent {
                for u in &r.image_urls {
                    if all_urls.len() < 4 && !all_urls.contains(u) {
                        all_urls.push(u.clone());
                    }
                }
            }
            tokio::spawn(async move {
                execute_lockdown(
                    &http_c,
                    &st_c,
                    guild_id,
                    channel_id,
                    message_id,
                    user_id,
                    username,
                    spray_reason,
                    "Cross-Channel Spray".to_string(),
                    content,
                    all_urls,
                    Vec::new(),
                    false,
                )
                .await;
            });
        } else {
            let http_c = http.clone();
            let st_c = Arc::clone(state);
            tokio::spawn(async move {
                let _ = delete_discord_message(&http_c, &st_c, channel_id, message_id).await;
            });
        }
        return true;
    }

    // Decide whether to run background Layer 2 (dHash) & Layer 3 (AI Vision) on Channel #1
    let suspicious = is_suspicious_image_drop(image_count, has_mass_mention, &content);
    let check_hash = has_hashes
        && (image_count >= 2
            || has_mass_mention
            || strict_scan
            || has_scam_hint_word(&content)
            || strip_mentions_len(&content) <= 100);
    let check_vision =
        ai_vision_enabled && state.config.ai.api_key.is_some() && (suspicious || strict_scan);

    if !check_hash && !check_vision {
        return false;
    }

    let http_c = http.clone();
    let st_c = Arc::clone(state);
    tokio::spawn(async move {
        run_deep_image_scan(
            &http_c,
            &st_c,
            guild_id,
            channel_id,
            message_id,
            user_id,
            username,
            content,
            image_urls,
            check_hash,
            check_vision,
        )
        .await;
    });

    false
}

#[allow(clippy::too_many_arguments)]
async fn run_deep_image_scan(
    http: &Client,
    state: &Arc<AppState>,
    guild_id: u64,
    channel_id: u64,
    message_id: u64,
    user_id: u64,
    username: String,
    content: String,
    image_urls: Vec<String>,
    check_hash: bool,
    check_vision: bool,
) {
    // Download up to 2 images for fast initial hash & vision check
    let mut decoded_imgs = Vec::new();
    let mut computed_hashes = Vec::new();

    for url in image_urls.iter().take(2) {
        if let Some(img) = vision::download_image_decoded(url).await {
            if let Some(h) = compute_dhash64(&img) {
                computed_hashes.push(h);
            }
            decoded_imgs.push(img);
        }
    }

    if decoded_imgs.is_empty() {
        return;
    }

    // LAYER 2: Perceptual dHash Database Match (instant, zero AI cost)
    if check_hash && !computed_hashes.is_empty() {
        let matched = state.antiphish.read().ok().and_then(|store| {
            for &h in &computed_hashes {
                if let Some((entry, dist)) = store.match_hash(h) {
                    return Some((entry, dist));
                }
            }
            None
        });

        if let Some((entry, dist)) = matched {
            let won_lock = state
                .antiphish
                .write()
                .map(|mut s| s.try_quarantine(guild_id, user_id))
                .unwrap_or(false);
            if won_lock {
                let reason = format!(
                    "Kecocokan Gambar Phishing (`{}` — jarak dHash `{dist}/64`)",
                    entry.label
                );
                execute_lockdown(
                    http,
                    state,
                    guild_id,
                    channel_id,
                    message_id,
                    user_id,
                    username,
                    reason,
                    entry.label,
                    content,
                    image_urls,
                    computed_hashes,
                    true,
                )
                .await;
            } else {
                let _ = delete_discord_message(http, state, channel_id, message_id).await;
            }
            return;
        }
    }

    // If another message already quarantined this user while images were downloading, delete this message too
    let already_quarantined = state
        .antiphish
        .write()
        .map(|mut s| s.is_quarantined(guild_id, user_id))
        .unwrap_or(false);
    if already_quarantined {
        let _ = delete_discord_message(http, state, channel_id, message_id).await;
        return;
    }

    // LAYER 3: AI Vision Classification for brand-new scam variants at Channel #1
    if !check_vision {
        return;
    }

    // Prevent concurrent or spammy Vision calls for the same user
    let (acquired_vision, became_quarantined) = {
        let Ok(mut store) = state.antiphish.write() else {
            return;
        };
        if store.is_quarantined(guild_id, user_id) {
            (false, true)
        } else if store.vision_inflight.contains(&(guild_id, user_id)) {
            (false, false)
        } else {
            let now = Instant::now();
            store
                .vision_cooldown
                .retain(|_, ts| now.saturating_duration_since(*ts) < Duration::from_secs(60));
            let in_cd = store
                .vision_cooldown
                .get(&(guild_id, user_id))
                .is_some_and(|t| now.saturating_duration_since(*t) < Duration::from_secs(VISION_USER_COOLDOWN_SECS));
            if in_cd {
                (false, false)
            } else {
                store.vision_inflight.insert((guild_id, user_id));
                store.vision_cooldown.insert((guild_id, user_id), now);
                (true, false)
            }
        }
    };

    if became_quarantined {
        let _ = delete_discord_message(http, state, channel_id, message_id).await;
        return;
    }
    if !acquired_vision {
        return;
    }

    let verdict_opt =
        vision::classify_images_with_vision(http, state, &decoded_imgs, &content, image_urls.len())
            .await;

    if let Ok(mut store) = state.antiphish.write() {
        store.vision_inflight.remove(&(guild_id, user_id));
    }

    let Some(verdict) = verdict_opt else {
        return;
    };

    if verdict.is_phishing && verdict.confidence >= VISION_MIN_CONFIDENCE {
        let won_lock = state
            .antiphish
            .write()
            .map(|mut s| s.try_quarantine(guild_id, user_id))
            .unwrap_or(false);
        if won_lock {
            let reason = format!(
                "AI Vision ({}% • {}): {}",
                verdict.confidence,
                verdict.category,
                if verdict.reason.is_empty() {
                    "Terdeteksi gambar phishing/scam"
                } else {
                    &verdict.reason
                }
            );
            execute_lockdown(
                http,
                state,
                guild_id,
                channel_id,
                message_id,
                user_id,
                username,
                reason,
                verdict.category,
                content,
                image_urls,
                computed_hashes,
                true,
            )
            .await;
        } else {
            let _ = delete_discord_message(http, state, channel_id, message_id).await;
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn execute_lockdown(
    http: &Client,
    state: &Arc<AppState>,
    guild_id: u64,
    trigger_channel_id: u64,
    trigger_message_id: u64,
    user_id: u64,
    username: String,
    reason: String,
    mut hash_label: String,
    msg_text: String,
    image_urls: Vec<String>,
    mut precomputed_hashes: Vec<u64>,
    auto_learn_confirmed: bool,
) {
    let now_unix = now_unix_secs();
    let single_guild = state
        .guild_names
        .read()
        .map(|m| m.len() <= 1)
        .unwrap_or(false);
    let (action, base_timeout_secs, dm_notify, ai_vision_enabled, log_channel_id, recent_msgs, offense_count) = {
        let Ok(mut store) = state.antiphish.write() else {
            return;
        };
        let msgs = store.drain_user_recent_msgs(guild_id, user_id);
        let offense_num = store.record_user_offense(guild_id, user_id, now_unix);
        (
            store.action,
            store.timeout_secs,
            store.dm_notify,
            store.ai_vision_enabled,
            store.log_channel_for_guild(guild_id, single_guild),
            msgs,
            offense_num,
        )
    };

    let effective_timeout_secs = AntiPhishStore::escalated_timeout_secs(base_timeout_secs, offense_count);
    let escalated = matches!(action, AntiPhishAction::Timeout) && effective_timeout_secs > base_timeout_secs;
    let audit_reason = format!("Kei Anti-Phishing (Offense #{offense_count}): {reason}");

    // STEP 1 (PRIORITY #1): LOCK DOWN ACCOUNT FIRST so hacked script / troll cannot spray remaining channels!
    let action_result: String = match action {
        AntiPhishAction::Timeout => {
            let until = unix_to_iso8601_utc(now_unix.saturating_add(effective_timeout_secs));
            match set_member_timeout(http, state, guild_id, user_id, Some(&until), &audit_reason).await {
                Ok(()) => {
                    if escalated {
                        format!(
                            "⏳ Timeout ({} • eskalasi pelanggaran #{offense_count})",
                            format_duration_human(effective_timeout_secs)
                        )
                    } else {
                        format!("⏳ Timeout ({})", format_duration_human(effective_timeout_secs))
                    }
                }
                Err(err) => {
                    state.log_err(format!("[AntiPhish] Failed to timeout {user_id}: {err}"));
                    "⚠️ Gagal Timeout (cek izin Moderate Members / posisi Role Bot)".to_string()
                }
            }
        }
        AntiPhishAction::Kick => match kick_member(http, state, guild_id, user_id, &audit_reason).await {
            Ok(()) => "👢 Kick Member".to_string(),
            Err(err) => {
                state.log_err(format!("[AntiPhish] Failed to kick {user_id}: {err}"));
                "⚠️ Gagal Kick (cek izin Kick Members / posisi Role Bot)".to_string()
            }
        },
        AntiPhishAction::Ban => match ban_member(http, state, guild_id, user_id, 1, &audit_reason).await {
            Ok(()) => "🔨 Ban + Hapus Pesan 1 Hari".to_string(),
            Err(err) => {
                state.log_err(format!("[AntiPhish] Failed to ban {user_id}: {err}"));
                "⚠️ Gagal Ban (cek izin Ban Members / posisi Role Bot)".to_string()
            }
        },
        AntiPhishAction::DeleteOnly => "🗑️ Hapus Pesan Saja".to_string(),
    };

    // STEP 2: RETROACTIVE CROSS-CHANNEL CLEANUP (delete ALL tracked messages across ALL channels!)
    let mut targets: Vec<(u64, u64)> = Vec::new();
    let mut seen = HashSet::new();
    let mut affected_channels: Vec<u64> = Vec::new();

    for m in &recent_msgs {
        if seen.insert((m.channel_id, m.message_id)) {
            targets.push((m.channel_id, m.message_id));
            if !affected_channels.contains(&m.channel_id) {
                affected_channels.push(m.channel_id);
            }
        }
    }
    if seen.insert((trigger_channel_id, trigger_message_id)) {
        targets.push((trigger_channel_id, trigger_message_id));
        if !affected_channels.contains(&trigger_channel_id) {
            affected_channels.push(trigger_channel_id);
        }
    }

    let delete_futs = targets.iter().take(28).map(|&(ch, mid)| async move {
        delete_discord_message(http, state, ch, mid).await.is_ok()
    });
    let delete_results = join_all(delete_futs).await;
    let deleted_count = delete_results.into_iter().filter(|&ok| ok).count();

    // STEP 3: ANTI HASH-POISONING — compute candidate dHashes, and ONLY auto-learn into blacklist
    // if confirmed phishing (dHash match or AI Vision >= 85%) so trolls spraying normal memes cannot poison DB!
    let extra_start = if precomputed_hashes.is_empty() { 0 } else { 2 };
    let mut downloaded_for_verify = Vec::new();
    for url in image_urls.iter().skip(extra_start).take(4usize.saturating_sub(extra_start)) {
        if let Some(img) = vision::download_image_decoded(url).await {
            if let Some(h) = compute_dhash64(&img) {
                if !precomputed_hashes.contains(&h) {
                    precomputed_hashes.push(h);
                }
            }
            if !auto_learn_confirmed && downloaded_for_verify.len() < 2 {
                downloaded_for_verify.push(img);
            }
        }
    }

    let mut should_auto_learn = auto_learn_confirmed;
    let mut hash_status_note: String;

    if auto_learn_confirmed {
        hash_status_note = String::new();
    } else if ai_vision_enabled && state.config.ai.api_key.is_some() && !downloaded_for_verify.is_empty() {
        match vision::classify_images_with_vision(
            http,
            state,
            &downloaded_for_verify,
            &msg_text,
            image_urls.len(),
        )
        .await
        {
            Some(verdict) if verdict.is_phishing && verdict.confidence >= VISION_MIN_CONFIDENCE => {
                should_auto_learn = true;
                hash_label = verdict.category.clone();
                hash_status_note = format!(
                    "terkonfirmasi AI {}% ({})",
                    verdict.confidence, verdict.category
                );
            }
            Some(_) => {
                hash_status_note =
                    "🛡️ Ditahan — AI menilai bukan phishing (anti hash-poisoning troll)".to_string();
            }
            None => {
                hash_status_note = format!(
                    "🛡️ 0 auto-learn ({} kandidat — klik 🧠 Simpan Hash jika scam)",
                    precomputed_hashes.len()
                );
            }
        }
    } else {
        hash_status_note = format!(
            "🛡️ 0 auto-learn ({} kandidat — klik 🧠 Simpan Hash jika scam)",
            precomputed_hashes.len()
        );
    }

    let mut learned_hash_ids = Vec::new();
    let candidate_hashes = if should_auto_learn {
        Vec::new()
    } else {
        precomputed_hashes.clone()
    };

    let incident_id = {
        let Ok(mut store) = state.antiphish.write() else {
            return;
        };
        if should_auto_learn {
            for h in precomputed_hashes {
                let (hid, inserted) = store.add_hash(h, &hash_label, "Auto-Learn");
                if inserted {
                    learned_hash_ids.push(hid);
                }
            }
        }
        store.record_incident(
            guild_id,
            user_id,
            username.clone(),
            reason.clone(),
            action_result.clone(),
            deleted_count,
            affected_channels.clone(),
            learned_hash_ids.clone(),
            candidate_hashes.clone(),
            offense_count,
        )
    };

    if should_auto_learn {
        hash_status_note = if hash_status_note.is_empty() {
            format!("`+{}` dHash disimpan", learned_hash_ids.len())
        } else {
            format!("`+{}` dHash ({hash_status_note})", learned_hash_ids.len())
        };
    }

    state.log(format!(
        "[AntiPhish] BLOCKED {username} ({user_id}) [offense #{offense_count}] on guild {guild_id}: {reason} | action={action_result} | deleted={deleted_count} msg(s) across {} ch | learned={} candidate={}.",
        affected_channels.len(),
        learned_hash_ids.len(),
        candidate_hashes.len()
    ));

    // STEP 4: DM Victim / Troll (best-effort)
    if dm_notify && !matches!(action, AntiPhishAction::DeleteOnly) {
        let http_dm = http.clone();
        let st_dm = Arc::clone(state);
        let guild_name = state
            .guild_names
            .read()
            .ok()
            .and_then(|m| m.get(&guild_id).cloned())
            .unwrap_or_else(|| "server Discord".to_string());
        let action_label = action_result.clone();
        let repeat_note = if offense_count >= 2 {
            format!("\n\n⚠️ **Catatan:** Ini pelanggaran ke-**{offense_count}** dalam 7 hari — durasi timeout dinaikkan otomatis.")
        } else {
            String::new()
        };
        tokio::spawn(async move {
            if let Ok(dm_ch) = open_dm_channel(&http_dm, &st_dm, user_id).await {
                let dm_payload = json!({
                    "embeds": [{
                        "title": "🛡️ Peringatan Keamanan Akun (Anti-Phishing)",
                        "color": 0xE67E22u32,
                        "description": format!(
                            "Halo! Akunmu di **{guild_name}** baru saja terdeteksi mengirim spam gambar phishing secara otomatis (kemungkinan akunmu terkena hack / token grabber).\n\n**Tindakan otomatis:** {action_label}{repeat_note}\n\n**Langkah pengamanan segera:**\n1. Segera **ganti password Discord** kamu.\n2. Aktifkan **2FA (Two-Factor Authentication)**.\n3. Cek *Authorized Apps* di pengaturan Discord dan cabut aplikasi mencurigakan.\n4. Hubungi Admin server jika akunmu sudah aman agar timeout bisa dilepas."
                        )
                    }]
                });
                let _ = send_channel_message_checked(&http_dm, &st_dm, dm_ch, dm_payload).await;
            }
        });
    }

    // STEP 5: Post Admin Alert Embed with 1-Click Recovery & Manual Learn Hash Buttons
    let alert_channel = log_channel_id.unwrap_or(trigger_channel_id);
    let ch_mentions: String = affected_channels
        .iter()
        .take(10)
        .map(|c| format!("<#{c}>"))
        .collect::<Vec<_>>()
        .join(", ");
    let ch_summary = if affected_channels.len() > 10 {
        format!("{ch_mentions} *(+{} lainnya)*", affected_channels.len() - 10)
    } else if ch_mentions.is_empty() {
        format!("<#{trigger_channel_id}>")
    } else {
        ch_mentions
    };

    let repeat_banner = if offense_count >= 2 {
        format!(
            "\n⚠️ **Pelanggaran ke-{offense_count} dalam 7 hari!** *(Kemungkinan troll/iseng berulang atau akun belum diamankan)*"
        )
    } else {
        String::new()
    };

    let mut alert_buttons = vec![
        json!({
            "type": 2,
            "style": 3,
            "label": "🔓 Lepas Timeout",
            "custom_id": format!("ap:untimeout:{user_id}:{guild_id}")
        }),
        json!({
            "type": 2,
            "style": 2,
            "label": "♻️ False Positive",
            "custom_id": format!("ap:fp:{user_id}:{incident_id}")
        }),
    ];

    if !candidate_hashes.is_empty() {
        alert_buttons.push(json!({
            "type": 2,
            "style": 1,
            "label": "🧠 Simpan Hash",
            "custom_id": format!("ap:learn:{incident_id}")
        }));
    } else {
        alert_buttons.push(json!({
            "type": 2,
            "style": 1,
            "label": "🛡️ Panel Anti-Phish",
            "custom_id": "ap:open"
        }));
    }

    alert_buttons.push(json!({
        "type": 2,
        "style": 4,
        "label": "👢 Kick",
        "custom_id": format!("ap:kick:{user_id}:{guild_id}")
    }));
    alert_buttons.push(json!({
        "type": 2,
        "style": 4,
        "label": "🔨 Ban 1d",
        "custom_id": format!("ap:ban:{user_id}:{guild_id}")
    }));

    let alert_payload = json!({
        "embeds": [{
            "author": bot_author(state, "ANTI-PHISHING SHIELD"),
            "title": if offense_count >= 2 {
                format!("🚨 Pelanggaran Berulang (#{offense_count}) Dihentikan!")
            } else {
                "🚨 Serangan Phishing / Spam Gambar Dihentikan!".to_string()
            },
            "color": 0xED4245u32,
            "description": format!(
                "Akun <@{user_id}> (`{username}` • `{user_id}`) ditahan otomatis agar tidak menyebar ke seluruh channel.{repeat_banner}"
            ),
            "fields": [
                { "name": "🔍 Pemicu Deteksi", "value": reason, "inline": false },
                { "name": "⚡ Tindakan", "value": action_result, "inline": true },
                { "name": "🧹 Pesan Dihapus", "value": format!("`{deleted_count}` pesan di {} channel", affected_channels.len()), "inline": true },
                { "name": "🧠 Status dHash", "value": hash_status_note, "inline": true },
                { "name": "📺 Channel Terdampak", "value": ch_summary, "inline": false }
            ],
            "footer": { "text": format!("Incident #{incident_id} • Pelanggaran #{offense_count} (7 hari) • Klik 🧠 Simpan Hash jika benar gambar scam") }
        }],
        "components": [{
            "type": 1,
            "components": alert_buttons
        }]
    });

    if let Err(err) = send_channel_message_checked(http, state, alert_channel, alert_payload).await {
        state.log_err(format!(
            "[AntiPhish] Gagal kirim alert ke channel {alert_channel}: {err}"
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::{detect_cross_channel_spray, is_suspicious_image_drop};
    use crate::antiphish::TrackedImageMsg;
    use std::time::Instant;

    #[test]
    fn flags_classic_four_image_mrbeast_drop() {
        assert!(is_suspicious_image_drop(4, false, ""));
        assert!(is_suspicious_image_drop(4, true, "@everyone"));
        assert!(is_suspicious_image_drop(3, false, "claim bonus now"));
        assert!(!is_suspicious_image_drop(1, false, "halo ini kucing aku"));
        assert!(!is_suspicious_image_drop(2, false, "screenshot main valo tadi malem seru banget"));
    }

    #[test]
    fn detects_multi_channel_image_spray_instantly() {
        let now = Instant::now();
        let one_ch = vec![TrackedImageMsg {
            channel_id: 100,
            message_id: 1,
            image_count: 4,
            has_mass_mention: true,
            at: now,
            image_urls: vec![],
            file_sizes: vec![84_112, 91_200, 62_304, 77_891],
        }];
        assert!(detect_cross_channel_spray(&one_ch, now).is_none());

        // Normal user sending DIFFERENT photos to 2 channels must NOT trigger false positive!
        let normal_two_ch = vec![
            TrackedImageMsg {
                channel_id: 100,
                message_id: 1,
                image_count: 2,
                has_mass_mention: false,
                at: now,
                image_urls: vec![],
                file_sizes: vec![120_000, 145_000],
            },
            TrackedImageMsg {
                channel_id: 200,
                message_id: 2,
                image_count: 2,
                has_mass_mention: false,
                at: now,
                image_urls: vec![],
                file_sizes: vec![310_400, 285_900],
            },
        ];
        assert!(detect_cross_channel_spray(&normal_two_ch, now).is_none());

        // Hacked account spraying the SAME 4 MrBeast images across 2 channels MUST trigger immediately!
        let hacked_two_ch = vec![
            TrackedImageMsg {
                channel_id: 100,
                message_id: 1,
                image_count: 4,
                has_mass_mention: false,
                at: now,
                image_urls: vec![],
                file_sizes: vec![84_112, 91_200, 62_304, 77_891],
            },
            TrackedImageMsg {
                channel_id: 200,
                message_id: 2,
                image_count: 4,
                has_mass_mention: false,
                at: now,
                image_urls: vec![],
                file_sizes: vec![84_112, 91_200, 62_304, 77_891],
            },
        ];
        assert!(detect_cross_channel_spray(&hacked_two_ch, now).is_some());
    }
}
