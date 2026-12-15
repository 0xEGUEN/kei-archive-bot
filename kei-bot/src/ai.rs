use std::{collections::VecDeque, sync::Arc, time::{Duration, Instant}};

use reqwest::Client;
use serde_json::{json, Value};
use tokio::time::timeout;

use crate::{
    discord::rest::DISCORD_API,
    state::{format_track_duration, AiMessage, AppState},
};

pub const AI_DEV_NOTICE: &str = "🚧 **Fitur AI Chat masih dalam tahap pengembangan / belum diaktifkan.**\nAdmin belum mengisi `AI_API_KEY` di `.env` *(mendukung Google Gemini, Groq, OpenRouter, & OpenAI-compatible)*.";
pub const AI_DISABLED_NOTICE: &str = "⏸️ **Fitur AI Chat sedang dinonaktifkan sementara oleh Admin.**\nAktifkan kembali lewat Web Dashboard → **Admin & Status**.";

const MAX_HISTORY_PER_CHANNEL: usize = 12;
const MAX_TRACKED_CHANNELS: usize = 30;
const MEMORY_TTL: Duration = Duration::from_secs(30 * 60);

pub enum AiReadyState {
    Ready,
    NoApiKey,
    Disabled,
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

fn build_system_prompt(state: &AppState) -> String {
    let mut prompt = state.ai_system_prompt();
    let mut extras = Vec::new();
    if let Some(track) = state.current_track() {
        let q_len = state.queue_snapshot().len();
        let dur = format_track_duration(track.duration_secs);
        extras.push(format!(
            "Sedang memutar di voice: '{}' oleh {} ({dur}), antrean: {q_len} lagu, volume: {}%, filter: {}.",
            track.title,
            track.author,
            state.volume_percent(),
            state.audio_filter()
        ));
    }
    if !extras.is_empty() {
        prompt.push_str("\n\n[Konteks Live Bot]\n");
        prompt.push_str(&extras.join("\n"));
    }
    prompt
}

pub async fn chat(
    http: &Client,
    state: &Arc<AppState>,
    channel_id: u64,
    user_id: Option<u64>,
    username: &str,
    user_prompt: &str,
) -> Result<String, String> {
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

    if let Err(wait_secs) = check_cooldown(state, user_id) {
        return Err(format!(
            "⏳ Tunggu **{wait_secs} detik** lagi sebelum kirim pesan AI berikutnya."
        ));
    }

    let cleaned_prompt = user_prompt.trim();
    if cleaned_prompt.is_empty() {
        return Err("Ketik pesan atau pertanyaan yang ingin ditanyakan ke AI.".to_string());
    }
    let bounded_prompt: String = cleaned_prompt.chars().take(1800).collect();
    let formatted_user_msg = format!("{username}: {bounded_prompt}");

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

    let mut messages = Vec::with_capacity(history_snapshot.len() + 2);
    messages.push(json!({
        "role": "system",
        "content": build_system_prompt(state)
    }));
    for m in &history_snapshot {
        messages.push(json!({
            "role": m.role,
            "content": m.content
        }));
    }
    messages.push(json!({
        "role": "user",
        "content": formatted_user_msg
    }));

    let model = state.ai_model();
    let body = json!({
        "model": model,
        "messages": messages,
        "max_tokens": state.config.ai.max_tokens,
        "temperature": 0.75
    });

    let mut req = http
        .post(&state.config.ai.base_url)
        .header("Authorization", format!("Bearer {api_key}"))
        .header("Content-Type", "application/json");

    if state.config.ai.base_url.contains("openrouter.ai") {
        req = req
            .header("HTTP-Referer", "https://github.com/0xEGUEN/kei-archive-bot")
            .header("X-Title", "Kei Archive Bot");
    }

    let resp = timeout(Duration::from_secs(35), req.json(&body).send())
        .await
        .map_err(|_| "⏱️ AI tidak merespons tepat waktu (timeout 35 detik). Coba lagi nanti.".to_string())?
        .map_err(|e| format!("❌ Gagal menghubungi server AI: {e}"))?;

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

    let val = timeout(Duration::from_secs(12), resp.json::<Value>())
        .await
        .map_err(|_| "⏱️ Timeout saat membaca respons AI.".to_string())?
        .map_err(|e| format!("❌ Respons AI tidak valid: {e}"))?;

    let reply = val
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
            content: reply.chars().take(1800).collect(),
        });
        while entry.1.len() > MAX_HISTORY_PER_CHANNEL {
            entry.1.pop_front();
        }
    }

    state.log(format!(
        "[AI] Replied to {username} in ch={channel_id} ({} chars, model={model}).",
        reply.chars().count()
    ));

    Ok(reply)
}
