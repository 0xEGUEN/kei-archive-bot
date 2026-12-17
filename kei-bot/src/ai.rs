use std::{collections::VecDeque, sync::Arc, time::{Duration, Instant}};

use reqwest::{header::HeaderMap, Client};
use serde_json::{json, Value};
use tokio::time::timeout;

use crate::{
    ai_actions::{self, AiActionContext},
    ai_media::AiMediaPayload,
    discord::rest::DISCORD_API,
    state::{AiMessage, AppState},
};

pub const AI_DEV_NOTICE: &str = "🚧 **Fitur AI Chat masih dalam tahap pengembangan / belum diaktifkan.**\nAdmin belum mengisi `AI_API_KEY` di `.env` *(mendukung Google Gemini, Groq, OpenRouter, & OpenAI-compatible)*.";
pub const AI_DISABLED_NOTICE: &str = "⏸️ **Fitur AI Chat sedang dinonaktifkan sementara oleh Admin.**\nAktifkan kembali lewat Web Dashboard → **Admin & Status**.";
pub const AI_VOICE_DEV_NOTICE: &str = "🚧 Voice AI masih dalam pengembangan — suara VC belum aktif.";

const MAX_HISTORY_PER_CHANNEL: usize = 12;
const MAX_TRACKED_CHANNELS: usize = 30;
const MEMORY_TTL: Duration = Duration::from_secs(30 * 60);

pub enum AiReadyState {
    Ready,
    NoApiKey,
    Disabled,
}

#[derive(Clone, Debug)]
pub struct AiChatReply {
    pub text: String,
    pub media_cards: Vec<Value>,
}

pub fn ready_state(state: &AppState) -> AiReadyState {
    if state.config.ai.api_key.is_none() {
        return AiReadyState::NoApiKey;
    }
    if !state.is_ai_enabled() {
        return AiReadyState::Disabled;
    }
    AiReadyState::Ready
}

pub fn is_ready(state: &AppState) -> bool {
    matches!(ready_state(state), AiReadyState::Ready)
}

pub fn status_summary(state: &AppState) -> (&'static str, String) {
    match ready_state(state) {
        AiReadyState::NoApiKey => (
            "dev",
            "🚧 Dalam Pengembangan (AI_API_KEY belum diisi di .env)".to_string(),
        ),
        AiReadyState::Disabled => (
            "disabled",
            format!(
                "⏸️ Dinonaktifkan ({} • {})",
                state.config.ai.provider_name,
                state.ai_model()
            ),
        ),
        AiReadyState::Ready => (
            "ready",
            format!(
                "🟢 Aktif ({} • {})",
                state.config.ai.provider_name,
                state.ai_model()
            ),
        ),
    }
}

pub fn format_token_count(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (idx, ch) in s.chars().rev().enumerate() {
        if idx > 0 && idx % 3 == 0 {
            out.push('.');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

pub fn build_usage_bar(used: u64, limit: u64) -> String {
    if limit == 0 {
        return String::new();
    }
    let pct_used = ((used as f64 / limit as f64) * 100.0).clamp(0.0, 100.0);
    let pct_rem = (100.0 - pct_used).clamp(0.0, 100.0);
    let filled = ((pct_used / 10.0).round() as usize).min(10);
    let empty = 10usize.saturating_sub(filled);
    let fill_char = if pct_used >= 90.0 {
        '🟥'
    } else if pct_used >= 70.0 {
        '🟨'
    } else {
        '🟩'
    };
    let bar: String = std::iter::repeat_n(fill_char, filled)
        .chain(std::iter::repeat_n('⬜', empty))
        .collect();
    format!("{bar} `{pct_used:.1}%` terpakai • sisa `{pct_rem:.1}%`")
}

fn header_u64(headers: &HeaderMap, names: &[&str]) -> Option<u64> {
    for &name in names {
        if let Some(raw) = headers.get(name).and_then(|v| v.to_str().ok()) {
            let digits: String = raw.trim().chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(v) = digits.parse::<u64>() {
                return Some(v);
            }
        }
    }
    None
}

fn header_str(headers: &HeaderMap, names: &[&str]) -> Option<String> {
    for &name in names {
        if let Some(raw) = headers.get(name).and_then(|v| v.to_str().ok()) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.chars().take(64).collect());
            }
        }
    }
    None
}

fn json_u64_any(v: &Value, pointers: &[&str]) -> Option<u64> {
    for &p in pointers {
        if let Some(val) = v.pointer(p) {
            if let Some(u) = val.as_u64() {
                return Some(u);
            }
            if let Some(f) = val.as_f64() {
                if f.is_finite() && f >= 0.0 {
                    return Some(f.round() as u64);
                }
            }
            if let Some(s) = val.as_str() {
                if let Ok(u) = s.trim().parse::<u64>() {
                    return Some(u);
                }
            }
        }
    }
    None
}

fn json_f64_any(v: &Value, pointers: &[&str]) -> Option<f64> {
    for &p in pointers {
        if let Some(val) = v.pointer(p) {
            if let Some(f) = val.as_f64() {
                if f.is_finite() {
                    return Some(f);
                }
            }
            if let Some(s) = val.as_str() {
                if let Ok(f) = s.trim().parse::<f64>() {
                    if f.is_finite() {
                        return Some(f);
                    }
                }
            }
        }
    }
    None
}

pub async fn fetch_provider_quota(http: &Client, state: &Arc<AppState>) -> Result<String, String> {
    let Some(api_key) = state.config.ai.api_key.as_deref() else {
        return Err("AI_API_KEY belum diisi di .env.".to_string());
    };

    let base = state.config.ai.base_url.trim_end_matches('/');
    let api_root = base
        .strip_suffix("/chat/completions")
        .unwrap_or(base)
        .trim_end_matches('/');

    let mut candidates: Vec<String> = Vec::new();
    if base.contains("openrouter.ai") {
        candidates.push("https://openrouter.ai/api/v1/auth/key".to_string());
    } else {
        candidates.push(format!("{api_root}/usage"));
        candidates.push(format!("{api_root}/quota"));
        candidates.push(format!("{api_root}/key"));
        candidates.push(format!("{api_root}/me"));
        candidates.push(format!("{api_root}/credits"));
    }

    for url in candidates {
        let Ok(Ok(resp)) = timeout(
            Duration::from_secs(5),
            http.get(&url)
                .header("Authorization", format!("Bearer {api_key}"))
                .send(),
        )
        .await
        else {
            continue;
        };

        let headers = resp.headers().clone();
        let hdr_limit = header_u64(
            &headers,
            &["x-ratelimit-limit-tokens", "x-token-limit", "x-quota-limit"],
        );
        let hdr_rem = header_u64(
            &headers,
            &[
                "x-ratelimit-remaining-tokens",
                "x-tokens-remaining",
                "x-token-remaining",
                "x-quota-remaining",
            ],
        );
        let hdr_reset = header_str(&headers, &["x-ratelimit-reset-tokens"]);

        if !resp.status().is_success() {
            if hdr_limit.is_some() || hdr_rem.is_some() {
                state.update_ai_provider_quota(hdr_limit, hdr_rem, hdr_reset, None);
                return Ok("Kuota rate-limit dari header provider berhasil diperbarui.".to_string());
            }
            continue;
        }

        let Ok(Ok(val)) = timeout(Duration::from_secs(5), resp.json::<Value>()).await else {
            continue;
        };

        // OpenRouter format: { data: { limit, usage, limit_remaining } }
        if base.contains("openrouter.ai") {
            let rem = json_f64_any(&val, &["/data/limit_remaining"]);
            let lim = json_f64_any(&val, &["/data/limit"]);
            let used = json_f64_any(&val, &["/data/usage"]).unwrap_or(0.0);
            let label = match (rem, lim) {
                (Some(r), Some(l)) => format!("Sisa ${r:.4} / ${l:.4} (terpakai ${used:.4})"),
                (None, None) => format!("Terpakai ${used:.4} (tanpa batas kredit)"),
                (Some(r), None) => format!("Sisa ${r:.4} (terpakai ${used:.4})"),
                (None, Some(l)) => format!("Terpakai ${used:.4} / ${l:.4}"),
            };
            state.update_ai_provider_quota(hdr_limit, hdr_rem, hdr_reset, Some(label.clone()));
            return Ok(format!("Kuota OpenRouter diperbarui: {label}"));
        }

        let tok_limit = json_u64_any(
            &val,
            &[
                "/token_limit",
                "/tokens_limit",
                "/quota_limit",
                "/limit_tokens",
                "/max_tokens",
                "/data/token_limit",
                "/data/quota_limit",
                "/quota/limit",
                "/quota/total",
                "/limit",
            ],
        )
        .or(hdr_limit);

        let tok_rem = json_u64_any(
            &val,
            &[
                "/remaining_tokens",
                "/tokens_remaining",
                "/token_remaining",
                "/quota_remaining",
                "/remaining",
                "/data/remaining_tokens",
                "/data/remaining",
                "/quota/remaining",
            ],
        )
        .or(hdr_rem);

        let tok_used = json_u64_any(
            &val,
            &[
                "/used_tokens",
                "/tokens_used",
                "/total_tokens",
                "/usage/total_tokens",
                "/data/used_tokens",
                "/quota/used",
            ],
        );

        let computed_rem = tok_rem.or_else(|| match (tok_limit, tok_used) {
            (Some(l), Some(u)) => Some(l.saturating_sub(u)),
            _ => None,
        });

        let credits_bal = json_f64_any(
            &val,
            &[
                "/credits",
                "/balance",
                "/remaining_credits",
                "/data/credits",
                "/data/balance",
            ],
        );

        if tok_limit.is_some() || computed_rem.is_some() || credits_bal.is_some() {
            let label = match (computed_rem, tok_limit, credits_bal) {
                (Some(r), Some(l), _) => format!(
                    "Sisa {} / {} token",
                    format_token_count(r),
                    format_token_count(l)
                ),
                (Some(r), None, _) => format!("Sisa {} token", format_token_count(r)),
                (_, _, Some(c)) => format!("Saldo/Credits: {c:.4}"),
                _ => "Kuota terdeteksi dari provider".to_string(),
            };
            state.update_ai_provider_quota(tok_limit, computed_rem, hdr_reset, Some(label.clone()));
            return Ok(format!("Kuota {} diperbarui: {label}", state.config.ai.provider_name));
        }
    }

    let snap = state.ai_usage_snapshot();
    if let Some(lim) = snap.token_limit {
        let rem = lim.saturating_sub(snap.total_tokens);
        Ok(format!(
            "Endpoint kuota live tidak disediakan {}; memakai tracker lokal: sisa {} / {} token.",
            state.config.ai.provider_name,
            format_token_count(rem),
            format_token_count(lim)
        ))
    } else {
        Ok(format!(
            "Provider {} tidak menyediakan endpoint kuota live. Atur AI_TOKEN_LIMIT di .env atau Web Dashboard untuk hitung sisa token otomatis (terpakai saat ini: {} token).",
            state.config.ai.provider_name,
            format_token_count(snap.total_tokens)
        ))
    }
}

pub async fn send_typing(http: &Client, state: &AppState, channel_id: &str) {
    let url = format!("{DISCORD_API}/channels/{channel_id}/typing");
    let _ = timeout(
        Duration::from_secs(4),
        http.post(&url)
            .header("Authorization", format!("Bot {}", state.config.token))
            .send(),
    )
    .await;
}

pub fn split_discord_chunks(text: &str, max_chars: usize) -> Vec<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return vec!["*(AI tidak mengembalikan teks.)*".to_string()];
    }
    let limit = max_chars.max(200);
    let mut chunks = Vec::new();
    let mut rest = trimmed;

    while rest.chars().count() > limit {
        let hard_byte = rest
            .char_indices()
            .nth(limit)
            .map(|(b, _)| b)
            .unwrap_or(rest.len());
        let slice = &rest[..hard_byte];
        let split_at = slice
            .rfind('\n')
            .filter(|&p| p > hard_byte / 2)
            .or_else(|| slice.rfind(' ').filter(|&p| p > hard_byte / 2))
            .unwrap_or(hard_byte);

        chunks.push(rest[..split_at].trim().to_string());
        rest = rest[split_at..].trim_start();
    }

    if !rest.is_empty() {
        chunks.push(rest.to_string());
    }
    chunks
}

pub fn check_cooldown(state: &AppState, user_id: Option<u64>) -> Result<(), u64> {
    let Some(uid) = user_id else {
        return Ok(());
    };
    let cd = Duration::from_secs(state.config.ai.cooldown_secs);
    let now = Instant::now();
    if let Ok(mut map) = state.ai_cooldowns.write() {
        if let Some(last) = map.get(&uid) {
            let elapsed = now.saturating_duration_since(*last);
            if elapsed < cd {
                let rem = (cd - elapsed).as_secs().max(1);
                return Err(rem);
            }
        }
        if map.len() > 200 {
            map.retain(|_, t| now.saturating_duration_since(*t) < cd);
        }
        map.insert(uid, now);
    }
    Ok(())
}

fn replace_ci_token(text: &str, needle: &str, replacement: &str, require_prefix_boundary: bool) -> String {
    if needle.is_empty() {
        return text.to_string();
    }
    let needle_chars: Vec<char> = needle.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    let bytes = text.as_bytes();

    while cursor < bytes.len() {
        let ch = text[cursor..].chars().next().unwrap();
        let prev_ok = if !require_prefix_boundary || cursor == 0 {
            true
        } else {
            text[..cursor]
                .chars()
                .next_back()
                .map(|p| !p.is_alphanumeric() && p != '_' && p != '<')
                .unwrap_or(true)
        };

        if prev_ok && ch == '@' {
            let after_at = cursor + ch.len_utf8();
            let mut rest_iter = text[after_at..].char_indices();
            let mut matched = true;
            let mut match_end = after_at;
            for &nc in &needle_chars {
                match rest_iter.next() {
                    Some((rel_idx, tc)) if tc.to_lowercase().eq(nc.to_lowercase()) => {
                        match_end = after_at + rel_idx + tc.len_utf8();
                    }
                    _ => {
                        matched = false;
                        break;
                    }
                }
            }
            if matched {
                let next_ok = text[match_end..]
                    .chars()
                    .next()
                    .map(|n| !n.is_alphanumeric() && n != '_')
                    .unwrap_or(true);
                if next_ok {
                    out.push_str(replacement);
                    cursor = match_end;
                    continue;
                }
            }
        }

        out.push(ch);
        cursor += ch.len_utf8();
    }
    out
}

pub fn resolve_and_sanitize_mentions(reply: &str, known_users: &[(u64, String)]) -> String {
    let mut out = replace_ci_token(reply, "everyone", "@\u{200B}everyone", false);
    out = replace_ci_token(&out, "here", "@\u{200B}here", false);

    // Sort longest name first so multi-word display names match before shorter prefixes
    let mut sorted: Vec<(u64, &str)> = known_users
        .iter()
        .filter(|(uid, name)| *uid > 0 && name.chars().count() >= 2)
        .map(|(uid, name)| (*uid, name.as_str()))
        .collect();
    sorted.sort_by_key(|a| std::cmp::Reverse(a.1.chars().count()));

    for (uid, name) in sorted {
        let tag = format!("<@{uid}>");
        out = replace_ci_token(&out, name, &tag, true);
    }
    out
}

fn build_system_prompt(
    state: &AppState,
    channel_id: u64,
    ctx: &AiActionContext,
    user_prompt: &str,
) -> String {
    let mut prompt = state.ai_system_prompt();
    let mut extras = Vec::new();
    if let Some(uid) = ctx.user_id {
        extras.push(format!(
            "Pengirim pesan saat ini: {} (tag Discord: <@{uid}>).",
            ctx.username
        ));
    } else {
        extras.push(format!("Pengirim pesan saat ini: {}.", ctx.username));
    }

    let known = state.known_ai_users(channel_id);
    let mut seen_ids = Vec::new();
    let mut user_tags = Vec::new();
    for (uid, name) in known.iter().rev() {
        if ctx.user_id == Some(*uid) || seen_ids.contains(uid) {
            continue;
        }
        seen_ids.push(*uid);
        user_tags.push(format!("{name} (<@{uid}>)"));
        if user_tags.len() >= 12 {
            break;
        }
    }
    if !user_tags.is_empty() {
        extras.push(format!(
            "User yang dikenal di channel ini: {}.",
            user_tags.join(", ")
        ));
    }

    let matched = if let Some(gid) = ctx.guild_id {
        let mut list = state.find_matching_guild_members(gid, user_prompt, 12);
        if ctx.is_bot_owner && list.len() < 12 {
            for (uid, aliases) in state.find_matching_guild_members_all(user_prompt, 12) {
                if !list.iter().any(|(existing, _)| *existing == uid) {
                    list.push((uid, aliases));
                    if list.len() >= 12 {
                        break;
                    }
                }
            }
        }
        list
    } else if ctx.is_bot_owner {
        state.find_matching_guild_members_all(user_prompt, 12)
    } else {
        Vec::new()
    };
    if !matched.is_empty() {
        let mut guild_tags = Vec::new();
        for (uid, aliases) in matched {
            if seen_ids.contains(&uid) {
                continue;
            }
            if ctx.user_id == Some(uid)
                && (!ctx.is_bot_owner
                    || aliases
                        .iter()
                        .all(|a| a.eq_ignore_ascii_case(&ctx.username)))
            {
                continue;
            }
            seen_ids.push(uid);
            let label = aliases.join(" / ");
            guild_tags.push(format!("{label} (<@{uid}>)"));
        }
        if !guild_tags.is_empty() {
            extras.push(format!(
                "Profil member server yang terdeteksi: {}.",
                guild_tags.join(", ")
            ));
        }
    }
    extras.push(
        "Kamu berjalan di Discord dan BISA men-tag / mention user langsung dengan menulis format persis <@USER_ID> (contoh: <@123456789>). Kalau user minta di-tag atau menyuruhmu men-tag seseorang dari daftar di atas, langsung pakai <@USER_ID>—jangan bilang kamu tidak bisa tag/ping. Jika ID seseorang belum ada di daftar di atas, JANGAN mengarang placeholder seperti `<@USER_ID>` atau `<@ID_NAMA>`; sebut saja namanya biasa atau minta user mention langsung orangnya. Dilarang memakai @everyone, @here, atau mention role."
            .to_string(),
    );
    extras.push(
        "Kamu juga terhubung langsung ke Discord dan BISA melihat gambar, lampiran foto, dan stiker Discord yang dikirim user (atau dari pesan yang di-reply user). Jika ada gambar atau stiker terlampir, langsung baca dan komentari isinya secara natural—jangan bilang kamu tidak punya akses ke Discord."
            .to_string(),
    );
    extras.push(ai_actions::build_media_actions_prompt_block());
    extras.push(ai_actions::build_message_actions_prompt_block(state, ctx));
    if ctx.allow_actions {
        extras.push(ai_actions::build_actions_prompt_block(state, ctx.guild_id));
    } else {
        extras.push(
            "User ini sedang chat lewat Direct Message (DM). Jawab obrolan seperti biasa (boleh kirim GIF/gambar jika diminta), dan jelaskan kalau kontrol musik/voice server hanya tersedia di channel server atau khusus Owner Bot."
                .to_string(),
        );
    }

    if !extras.is_empty() {
        prompt.push_str("\n\n[Konteks Live Bot & Discord]\n");
        prompt.push_str(&extras.join("\n"));
    }
    prompt
}

pub(crate) async fn send_chat_completion_req(
    http: &Client,
    state: &AppState,
    api_key: &str,
    body: &Value,
) -> Result<reqwest::Response, String> {
    let mut req = http
        .post(&state.config.ai.base_url)
        .timeout(Duration::from_secs(45))
        .header("Authorization", format!("Bearer {api_key}"))
        .header("Content-Type", "application/json");

    if state.config.ai.base_url.contains("openrouter.ai") {
        req = req
            .header("HTTP-Referer", "https://github.com/0xEGUEN/kei-archive-bot")
            .header("X-Title", "Kei Archive Bot");
    }

    timeout(Duration::from_secs(46), req.json(body).send())
        .await
        .map_err(|_| "⏱️ AI tidak merespons tepat waktu (timeout 45 detik). Coba lagi nanti.".to_string())?
        .map_err(|e| format!("❌ Gagal menghubungi server AI: {e}"))
}

#[allow(clippy::too_many_arguments)]
pub async fn chat(
    http: &Client,
    state: &Arc<AppState>,
    channel_id: u64,
    ctx: &AiActionContext,
    user_prompt: &str,
    media: &AiMediaPayload,
    cooldown_reserved: bool,
) -> Result<AiChatReply, String> {
    let api_key = match ready_state(state) {
        AiReadyState::NoApiKey => return Err(AI_DEV_NOTICE.to_string()),
        AiReadyState::Disabled => return Err(AI_DISABLED_NOTICE.to_string()),
        AiReadyState::Ready => state
            .config
            .ai
            .api_key
            .clone()
            .ok_or_else(|| AI_DEV_NOTICE.to_string())?,
    };

    let cleaned_prompt = user_prompt.trim();
    if cleaned_prompt.is_empty() && media.is_empty() {
        return Err("Ketik pesan atau lampirkan gambar/stiker untuk ditanyakan ke AI.".to_string());
    }

    if !cooldown_reserved {
        if let Err(wait_secs) = check_cooldown(state, ctx.user_id) {
            return Err(format!(
                "⏳ Tunggu **{wait_secs} detik** lagi sebelum kirim pesan AI berikutnya."
            ));
        }
    }
    let effective_prompt = if cleaned_prompt.is_empty() {
        "Lihat gambar/stiker yang baru aku kirim ini dan tanggapi dengan santai."
    } else {
        cleaned_prompt
    };
    let bounded_prompt: String = effective_prompt.chars().take(1800).collect();
    let media_tag = media.summary_tag();
    let text_with_media = if media_tag.is_empty() {
        bounded_prompt
    } else {
        format!("{bounded_prompt}\n{media_tag}")
    };

    if let Some(uid) = ctx.user_id {
        state.remember_ai_user(channel_id, uid, &ctx.username);
        if let Some(gid) = ctx.guild_id {
            state.remember_guild_member_names(gid, uid, &[Some(&ctx.username)]);
        }
    }
    crate::discord::rest::ensure_channel_scanned_and_search_members(
        http,
        state,
        ctx.guild_id,
        channel_id,
        effective_prompt,
    )
    .await;
    let formatted_user_msg = match ctx.user_id {
        Some(uid) => format!("{} (<@{uid}>): {text_with_media}", ctx.username),
        None => format!("{}: {text_with_media}", ctx.username),
    };

    // Read channel memory snapshot (prune expired)
    let history_snapshot: Vec<AiMessage> = state
        .ai_memory
        .write()
        .ok()
        .map(|mut map| {
            let now = Instant::now();
            map.retain(|_, (ts, _)| now.saturating_duration_since(*ts) < MEMORY_TTL);
            map.get(&channel_id)
                .map(|(_, q)| q.iter().cloned().collect())
                .unwrap_or_default()
        })
        .unwrap_or_default();

    let mut base_messages = Vec::with_capacity(history_snapshot.len() + 2);
    base_messages.push(json!({
        "role": "system",
        "content": build_system_prompt(state, channel_id, ctx, effective_prompt)
    }));
    for m in &history_snapshot {
        base_messages.push(json!({
            "role": m.role,
            "content": m.content
        }));
    }

    let has_images = !media.images.is_empty();
    let mut messages = base_messages.clone();
    if has_images {
        let mut content_parts = vec![json!({
            "type": "text",
            "text": formatted_user_msg
        })];
        for img in &media.images {
            content_parts.push(json!({
                "type": "image_url",
                "image_url": {
                    "url": img.data_url
                }
            }));
        }
        messages.push(json!({
            "role": "user",
            "content": content_parts
        }));
    } else {
        messages.push(json!({
            "role": "user",
            "content": formatted_user_msg
        }));
    }

    let model = state.ai_model();
    let body = json!({
        "model": model,
        "messages": messages,
        "max_tokens": state.config.ai.max_tokens,
        "temperature": 0.75
    });

    let mut resp = send_chat_completion_req(http, state, &api_key, &body).await?;

    // If model is text-only and rejected multimodal image_url (400/404/415/422 or 500 vision error), retry gracefully as text-only
    let status_code = resp.status().as_u16();
    if has_images && matches!(status_code, 400 | 404 | 415 | 422 | 500) {
        let err_status = resp.status();
        let err_body = timeout(Duration::from_secs(6), resp.text())
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();
        let err_low = err_body.to_ascii_lowercase();
        let is_vision_rejection = status_code != 500
            || err_low.contains("vision")
            || err_low.contains("image")
            || err_low.contains("multimodal")
            || err_low.contains("string");
        if is_vision_rejection {
            state.log(format!(
                "[AI] Model '{model}' rejected multimodal image payload ({err_status}), retrying as text-only: {}",
                err_body.chars().take(160).collect::<String>()
            ));
            let mut fallback_messages = base_messages;
            fallback_messages.push(json!({
                "role": "user",
                "content": format!(
                    "{formatted_user_msg}\n[Catatan sistem: model aktif `{model}` tidak mendukung baca gambar/vision. Jika ada nama stiker di atas, kamu tetap bisa komentari nama stikernya, lalu info singkat ke user bahwa untuk membaca gambar/stiker secara visual perlu ganti model vision di Web Dashboard seperti `nova/sensenova-6.8-flash`, `atmoro/alicn/qwen3.8-omni-flash`, atau `atmoro/az/gpt-5.4-mini`.]"
                )
            }));
            let fallback_body = json!({
                "model": model,
                "messages": fallback_messages,
                "max_tokens": state.config.ai.max_tokens,
                "temperature": 0.75
            });
            resp = send_chat_completion_req(http, state, &api_key, &fallback_body).await?;
        } else {
            let short_err: String = serde_json::from_str::<Value>(&err_body)
                .ok()
                .and_then(|v| {
                    v.pointer("/error/message")
                        .or_else(|| v.get("error"))
                        .or_else(|| v.get("message"))
                        .and_then(Value::as_str)
                        .map(String::from)
                })
                .unwrap_or_else(|| err_body.chars().take(180).collect());
            state.log_err(format!("[AI] HTTP {err_status}: {short_err}"));
            return Err(format!("❌ API AI mengembalikan error ({err_status}): {short_err}"));
        }
    }

    if !resp.status().is_success() {
        let status = resp.status();
        let err_body = timeout(Duration::from_secs(8), resp.text())
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();
        let short_err: String = serde_json::from_str::<Value>(&err_body)
            .ok()
            .and_then(|v| {
                v.pointer("/error/message")
                    .or_else(|| v.get("error"))
                    .or_else(|| v.get("message"))
                    .and_then(Value::as_str)
                    .map(String::from)
            })
            .unwrap_or_else(|| err_body.chars().take(180).collect());
        state.log_err(format!("[AI] HTTP {status}: {short_err}"));
        return Err(format!("❌ API AI mengembalikan error ({status}): {short_err}"));
    }

    let resp_headers = resp.headers().clone();
    let hdr_limit_tokens = header_u64(
        &resp_headers,
        &["x-ratelimit-limit-tokens", "x-token-limit", "x-quota-limit"],
    );
    let hdr_rem_tokens = header_u64(
        &resp_headers,
        &[
            "x-ratelimit-remaining-tokens",
            "x-tokens-remaining",
            "x-token-remaining",
            "x-quota-remaining",
        ],
    );
    let hdr_reset_tokens = header_str(&resp_headers, &["x-ratelimit-reset-tokens"]);
    let hdr_limit_reqs = header_u64(&resp_headers, &["x-ratelimit-limit-requests"]);
    let hdr_rem_reqs = header_u64(&resp_headers, &["x-ratelimit-remaining-requests"]);

    let val = timeout(Duration::from_secs(12), resp.json::<Value>())
        .await
        .map_err(|_| "⏱️ Timeout saat membaca respons AI.".to_string())?
        .map_err(|e| format!("❌ Respons AI tidak valid: {e}"))?;

    let raw_reply = val
        .pointer("/choices/0/message/content")
        .and_then(|v| {
            if let Some(s) = v.as_str() {
                Some(s.trim().to_string())
            } else if let Some(arr) = v.as_array() {
                let joined = arr
                    .iter()
                    .filter_map(|p| p.get("text").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join("");
                let t = joined.trim().to_string();
                if t.is_empty() { None } else { Some(t) }
            } else {
                None
            }
        })
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "❌ AI tidak mengembalikan jawaban teks.".to_string())?;

    let mut known_users = state.known_ai_users(channel_id);
    if ctx.is_bot_owner {
        known_users.extend(state.known_all_guild_members_flat());
    } else if let Some(gid) = ctx.guild_id {
        known_users.extend(state.known_guild_members_flat(gid));
    }
    let (clean_text, parsed_actions) = ai_actions::extract_actions(&raw_reply);
    let sanitized_text = resolve_and_sanitize_mentions(&clean_text, &known_users);
    let action_exec = if parsed_actions.is_empty() {
        ai_actions::AiActionExecution::default()
    } else {
        ai_actions::execute_actions(http, state, ctx, parsed_actions).await
    };
    let action_lines = action_exec.messages;
    let media_cards = action_exec.media_cards;
    let reply = match (sanitized_text.is_empty(), action_lines.is_empty()) {
        (false, true) => sanitized_text,
        (true, false) => action_lines.join("\n"),
        (false, false) => format!("{sanitized_text}\n\n{}", action_lines.join("\n")),
        (true, true) => {
            if media_cards.is_empty() {
                "*(Selesai.)*".to_string()
            } else {
                String::new()
            }
        }
    };

    // Extract exact token usage from API response (fallback to ~chars/4 estimate if omitted)
    let raw_prompt_tok = val
        .pointer("/usage/prompt_tokens")
        .or_else(|| val.pointer("/usage/input_tokens"))
        .and_then(Value::as_u64);
    let raw_comp_tok = val
        .pointer("/usage/completion_tokens")
        .or_else(|| val.pointer("/usage/output_tokens"))
        .and_then(Value::as_u64);
    let raw_total_tok = val.pointer("/usage/total_tokens").and_then(Value::as_u64);

    let (prompt_tok, comp_tok, total_tok, estimated) =
        if raw_prompt_tok.is_some() || raw_comp_tok.is_some() || raw_total_tok.is_some() {
            let p = raw_prompt_tok.unwrap_or(0);
            let c = raw_comp_tok.unwrap_or(0);
            let t = raw_total_tok.unwrap_or_else(|| p.saturating_add(c));
            (p, c, t, false)
        } else {
            let est_in = (formatted_user_msg.chars().count() as u64 / 4).max(1);
            let est_out = (reply.chars().count() as u64 / 4).max(1);
            (est_in, est_out, est_in.saturating_add(est_out), true)
        };

    state.record_ai_usage(
        prompt_tok,
        comp_tok,
        total_tok,
        estimated,
        &model,
        hdr_limit_tokens,
        hdr_rem_tokens,
        hdr_reset_tokens,
        hdr_limit_reqs,
        hdr_rem_reqs,
    );

    let memory_reply = if reply.is_empty() && !media_cards.is_empty() {
        "*(Mengirimkan GIF/gambar.)*".to_string()
    } else {
        reply.chars().take(1800).collect()
    };

    // Save turn to channel short-term memory
    if let Ok(mut map) = state.ai_memory.write() {
        let now = Instant::now();
        if map.len() >= MAX_TRACKED_CHANNELS && !map.contains_key(&channel_id) {
            if let Some(oldest_key) = map
                .iter()
                .min_by_key(|(_, (ts, _))| *ts)
                .map(|(&k, _)| k)
            {
                map.remove(&oldest_key);
            }
        }
        let entry = map
            .entry(channel_id)
            .or_insert_with(|| (now, VecDeque::with_capacity(MAX_HISTORY_PER_CHANNEL)));
        entry.0 = now;
        entry.1.push_back(AiMessage {
            role: "user".to_string(),
            content: formatted_user_msg,
        });
        entry.1.push_back(AiMessage {
            role: "assistant".to_string(),
            content: memory_reply,
        });
        while entry.1.len() > MAX_HISTORY_PER_CHANNEL {
            entry.1.pop_front();
        }
    }

    let est_tag = if estimated { " ~est" } else { "" };
    state.log(format!(
        "[AI] Replied to {} in ch={channel_id} ({} chars, model={model}, imgs={}, media_cards={}, tokens={total_tok}{est_tag} [in:{prompt_tok}/out:{comp_tok}]).",
        ctx.username,
        reply.chars().count(),
        media.images.len(),
        media_cards.len()
    ));

    Ok(AiChatReply {
        text: reply,
        media_cards,
    })
}

#[cfg(test)]
mod tests {
    use super::resolve_and_sanitize_mentions;

    #[test]
    fn resolves_names_and_defangs_broadcasts() {
        let known = vec![
            (111u64, "Air Minum Kemasan".to_string()),
            (222u64, "adwa".to_string()),
        ];
        let input = "Halo @Air Minum Kemasan dan @adwa! Jangan @everyone atau @here, email foo@adwa.com, tag langsung <@111>.";
        let out = resolve_and_sanitize_mentions(input, &known);
        assert!(out.contains("Halo <@111> dan <@222>!"));
        assert!(out.contains("@\u{200B}everyone"));
        assert!(out.contains("@\u{200B}here"));
        assert!(out.contains("foo@adwa.com"));
        assert!(out.contains("tag langsung <@111>."));
    }
}
