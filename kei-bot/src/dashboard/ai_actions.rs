use std::sync::Arc;

use serde_json::{json, Value};

use crate::{ai, state::AppState};

pub fn build_ai_json(state: &AppState) -> Value {
    let (ai_status_kind, ai_status_label) = ai::status_summary(state);
    let (ai_mem_channels, ai_mem_messages) = state.ai_memory_counts();

    json!({
        "has_api_key": state.config.ai.api_key.is_some(),
        "enabled": state.is_ai_enabled(),
        "status_kind": ai_status_kind,
        "status_label": ai_status_label,
        "provider": state.config.ai.provider_name,
        "model": state.ai_model(),
        "system_prompt": state.ai_system_prompt(),
        "channel_id": state.ai_channel_id().map(|v| v.to_string()),
        "memory_channels": ai_mem_channels,
        "memory_messages": ai_mem_messages
    })
}

pub fn handle_action(
    state: &Arc<AppState>,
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
        "ai_config" => {
            if let Some(model) = req_json.get("model").and_then(Value::as_str) {
                state.set_ai_model(model);
            }
            if let Some(prompt) = req_json.get("system_prompt").and_then(Value::as_str) {
                state.set_ai_system_prompt(prompt);
            }
            if let Some(ch_raw) = req_json.get("channel_id").and_then(Value::as_str) {
                let trimmed = ch_raw.trim();
                if trimmed.is_empty() {
                    state.set_ai_channel_id(None);
                } else if let Ok(cid) = trimmed.parse::<u64>() {
                    state.set_ai_channel_id(Some(cid));
                } else {
                    return Some(Err(
                        "AI Channel ID harus berupa angka valid atau kosong.".to_string(),
                    ));
                }
            }
            state.log(format!(
                "[Web UI] Updated AI config (model={}, channel={:?}).",
                state.ai_model(),
                state.ai_channel_id()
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
        _ => None,
    }
}
