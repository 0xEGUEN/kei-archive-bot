use std::sync::Arc;

use reqwest::Client as HttpClient;
use serde_json::{json, Value};

use crate::{ai, state::AppState};

pub fn build_ai_json(state: &AppState) -> Value {
    let (ai_status_kind, ai_status_label) = ai::status_summary(state);
    let (ai_mem_channels, ai_mem_messages) = state.ai_memory_counts();
    let usage = state.ai_usage_snapshot();

    let (remaining_tokens, remaining_percent) = match usage.token_limit {
        Some(limit) if limit > 0 => {
            let rem = limit.saturating_sub(usage.total_tokens);
            let pct = ((rem as f64 / limit as f64) * 100.0).clamp(0.0, 100.0);
            (Some(rem), Some((pct * 10.0).round() / 10.0))
        }
        _ => match (usage.provider_remaining_tokens, usage.provider_limit_tokens) {
            (Some(rem), Some(lim)) if lim > 0 => {
                let pct = ((rem as f64 / lim as f64) * 100.0).clamp(0.0, 100.0);
                (Some(rem), Some((pct * 10.0).round() / 10.0))
            }
            (Some(rem), None) => (Some(rem), None),
            _ => (None, None),
        },
    };

    json!({
        "has_api_key": state.config.ai.api_key.is_some(),
        "enabled": state.is_ai_enabled(),
        "voice_enabled": state.is_ai_voice_enabled(),
        "dm_enabled": state.is_dm_enabled(),
        "status_kind": ai_status_kind,
        "status_label": ai_status_label,
        "provider": state.config.ai.provider_name,
        "model": state.ai_model(),
        "system_prompt": state.ai_system_prompt(),
        "channel_id": state.ai_channel_id().map(|v| v.to_string()),
        "memory_channels": ai_mem_channels,
        "memory_messages": ai_mem_messages,
        "usage": {
            "prompt_tokens": usage.prompt_tokens,
            "completion_tokens": usage.completion_tokens,
            "total_tokens": usage.total_tokens,
            "request_count": usage.request_count,
            "last_prompt_tokens": usage.last_prompt_tokens,
            "last_completion_tokens": usage.last_completion_tokens,
            "last_total_tokens": usage.last_total_tokens,
            "last_estimated": usage.last_estimated,
            "last_model": usage.last_model,
            "token_limit": usage.token_limit,
            "remaining_tokens": remaining_tokens,
            "remaining_percent": remaining_percent,
            "provider_limit_tokens": usage.provider_limit_tokens,
            "provider_remaining_tokens": usage.provider_remaining_tokens,
            "provider_reset_tokens": usage.provider_reset_tokens,
            "provider_limit_requests": usage.provider_limit_requests,
            "provider_remaining_requests": usage.provider_remaining_requests,
            "provider_credits_label": usage.provider_credits_label
        }
    })
}

pub fn handle_action(
    state: &Arc<AppState>,
    http: &HttpClient,
    action: &str,
    req_json: &Value,
) -> Option<Result<String, String>> {
    match action {
        "ai_toggle" => {
            if state.config.ai.api_key.is_none() {
                return Some(Err(
                    "AI_API_KEY belum diisi di .env (fitur AI masih dalam tahap pengembangan)."
                        .to_string(),
                ));
            }
            let next = state.set_ai_enabled(!state.is_ai_enabled());
            state.log(format!(
                "[Web UI] AI Chat: {}",
                if next { "ON" } else { "OFF" }
            ));
            Some(Ok(format!(
                "AI Chat sekarang: {}.",
                if next { "Aktif" } else { "Dimatikan" }
            )))
        }
        "dm_toggle" => {
            let next = state.toggle_dm_enabled();
            state.log(format!(
                "[Web UI] DM Mode: {}",
                if next { "ON" } else { "OFF" }
            ));
            Some(Ok(format!(
                "Mode Direct Message (DM) sekarang: {}.",
                if next { "ON (Aktif)" } else { "OFF (Dimatikan)" }
            )))
        }
        "ai_voice_toggle" => {
            let next = state.toggle_ai_voice_enabled();
            state.log(format!(
                "[Web UI] AI Voice (Dev): {}",
                if next { "ON" } else { "OFF" }
            ));
            Some(Ok(format!(
                "🚧 Preferensi Voice AI sekarang: {} (fitur masih dalam pengembangan).",
                if next { "Enabled (Siap)" } else { "Disabled (Off)" }
            )))
        }
        "ai_config" => {
            // Validate all fields before mutating state so invalid input never causes partial saves
            let parsed_channel: Option<Option<u64>> =
                if let Some(ch_raw) = req_json.get("channel_id").and_then(Value::as_str) {
                    let trimmed = ch_raw.trim();
                    if trimmed.is_empty() {
                        Some(None)
                    } else if let Ok(cid) = trimmed.parse::<u64>() {
                        Some(Some(cid))
                    } else {
                        return Some(Err(
                            "AI Channel ID harus berupa angka valid atau kosong.".to_string(),
                        ));
                    }
                } else {
                    None
                };

            let parsed_limit: Option<Option<u64>> = if let Some(lim_val) = req_json.get("token_limit")
            {
                if lim_val.is_null() {
                    Some(None)
                } else if let Some(raw) = lim_val.as_str() {
                    let cleaned: String = raw
                        .trim()
                        .chars()
                        .filter(|c| !matches!(c, '.' | ',' | '_' | ' '))
                        .collect();
                    if cleaned.is_empty() || cleaned == "0" {
                        Some(None)
                    } else if let Ok(n) = cleaned.parse::<u64>() {
                        Some(Some(n))
                    } else {
                        return Some(Err(
                            "Token Limit harus berupa angka valid (contoh: 1000000) atau kosong."
                                .to_string(),
                        ));
                    }
                } else if let Some(n) = lim_val.as_u64() {
                    Some(if n == 0 { None } else { Some(n) })
                } else {
                    return Some(Err("Token Limit harus berupa angka valid.".to_string()));
                }
            } else {
                None
            };

            if let Some(model) = req_json.get("model").and_then(Value::as_str) {
                state.set_ai_model(model);
            }
            if let Some(prompt) = req_json.get("system_prompt").and_then(Value::as_str) {
                state.set_ai_system_prompt(prompt);
            }
            if let Some(ch_opt) = parsed_channel {
                state.set_ai_channel_id(ch_opt);
            }
            if let Some(lim_opt) = parsed_limit {
                state.set_ai_token_limit(lim_opt);
            }
            state.log(format!(
                "[Web UI] Updated AI config (model={}, channel={:?}, token_limit={:?}).",
                state.ai_model(),
                state.ai_channel_id(),
                state.ai_usage_snapshot().token_limit
            ));
            Some(Ok("Pengaturan AI Chat berhasil disimpan!".to_string()))
        }
        "ai_clear_memory" => {
            let cleared = state.clear_all_ai_memory();
            state.log(format!("[Web UI] Cleared AI memory ({cleared} messages)."));
            Some(Ok(format!(
                "Memori AI dibersihkan ({cleared} pesan dihapus)."
            )))
        }
        "ai_reset_usage" => {
            let prev = state.reset_ai_usage_counters();
            state.log(format!(
                "[Web UI] Reset AI token usage counter (was {prev} tokens)."
            ));
            Some(Ok(format!(
                "Counter token usage direset ke 0 (sebelumnya {} token).",
                ai::format_token_count(prev)
            )))
        }
        "ai_check_quota" => {
            if state.config.ai.api_key.is_none() {
                return Some(Err("AI_API_KEY belum diisi di .env.".to_string()));
            }
            let st_c = Arc::clone(state);
            let http_c = http.clone();
            tokio::spawn(async move {
                match ai::fetch_provider_quota(&http_c, &st_c).await {
                    Ok(msg) => st_c.log(format!("[AI Quota] {msg}")),
                    Err(err) => st_c.log_err(format!("[AI Quota] {err}")),
                }
            });
            Some(Ok(
                "Sedang mengecek kuota live dari provider AI... (tampilan otomatis ter-update)."
                    .to_string(),
            ))
        }
        _ => None,
    }
}
