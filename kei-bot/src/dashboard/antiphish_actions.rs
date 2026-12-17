use std::sync::Arc;

use serde_json::{json, Value};

use crate::{antiphish::AntiPhishAction, state::AppState};

pub fn build_antiphish_json(state: &AppState) -> Value {
    let Ok(s) = state.antiphish.read() else {
        return json!({});
    };
    let incidents: Vec<Value> = s
        .incidents
        .iter()
        .take(5)
        .map(|i| {
            json!({
                "id": i.id,
                "user_id": i.user_id.to_string(),
                "username": i.username,
                "reason": i.reason,
                "action_taken": i.action_taken,
                "deleted_count": i.deleted_count,
                "channel_count": i.channel_ids.len(),
                "timestamp": i.timestamp
            })
        })
        .collect();

    json!({
        "enabled": s.enabled,
        "ai_vision_enabled": s.ai_vision_enabled,
        "has_ai_key": state.config.ai.api_key.is_some(),
        "strict_scan": s.strict_scan,
        "dm_notify": s.dm_notify,
        "action": s.action.as_str(),
        "timeout_secs": s.timeout_secs,
        "action_label": s.action.label(s.timeout_secs),
        "log_channel_id": s.log_channel_id.map(|c| c.to_string()),
        "whitelist_channels": s.whitelist_channels.iter().map(|c| c.to_string()).collect::<Vec<_>>(),
        "hash_count": s.hashes.len(),
        "blocked_total": s.blocked_total,
        "incidents": incidents
    })
}

pub fn handle_action(
    state: &Arc<AppState>,
    action: &str,
    req_json: &Value,
) -> Option<Result<String, String>> {
    match action {
        "antiphish_toggle" => {
            let on = state
                .antiphish
                .write()
                .map(|mut s| {
                    s.enabled = !s.enabled;
                    s.save();
                    s.enabled
                })
                .unwrap_or(true);
            state.log(format!("[Web UI] Anti-Phishing -> {}", if on { "ON" } else { "OFF" }));
            Some(Ok(format!(
                "Proteksi Anti-Phishing sekarang: {}.",
                if on { "AKTIF" } else { "NONAKTIF" }
            )))
        }
        "antiphish_toggle_ai" => {
            let on = state
                .antiphish
                .write()
                .map(|mut s| {
                    s.ai_vision_enabled = !s.ai_vision_enabled;
                    s.save();
                    s.ai_vision_enabled
                })
                .unwrap_or(true);
            state.log(format!(
                "[Web UI] Anti-Phishing AI Vision -> {}",
                if on { "ON" } else { "OFF" }
            ));
            Some(Ok(format!(
                "AI Vision Anti-Phishing: {}.",
                if on { "Aktif" } else { "Dimatikan" }
            )))
        }
        "antiphish_toggle_strict" => {
            let strict = state
                .antiphish
                .write()
                .map(|mut s| {
                    s.strict_scan = !s.strict_scan;
                    s.save();
                    s.strict_scan
                })
                .unwrap_or(false);
            state.log(format!(
                "[Web UI] Anti-Phishing Strict Mode -> {}",
                if strict { "ON" } else { "OFF" }
            ));
            Some(Ok(format!(
                "Mode scan Anti-Phishing: {}.",
                if strict { "Ketat (Semua Gambar)" } else { "Hemat Kuota (Cerdas)" }
            )))
        }
        "antiphish_toggle_dm" => {
            let on = state
                .antiphish
                .write()
                .map(|mut s| {
                    s.dm_notify = !s.dm_notify;
                    s.save();
                    s.dm_notify
                })
                .unwrap_or(true);
            Some(Ok(format!(
                "DM peringatan keamanan korban: {}.",
                if on { "Aktif" } else { "Nonaktif" }
            )))
        }
        "antiphish_config" => {
            let act_str = req_json
                .get("action_mode")
                .and_then(Value::as_str)
                .unwrap_or("timeout");
            let new_action = AntiPhishAction::parse(act_str);

            let timeout_secs = req_json
                .get("timeout_secs")
                .and_then(|v| {
                    v.as_u64()
                        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
                })
                .unwrap_or(3600)
                .clamp(60, 28 * 86_400);

            let raw_log = req_json
                .get("log_channel_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let log_channel_id = if raw_log.is_empty() {
                None
            } else {
                match raw_log.parse::<u64>() {
                    Ok(id) if id > 0 => Some(id),
                    _ => return Some(Err("Log Channel ID harus berupa angka valid atau kosong.".to_string())),
                }
            };

            let raw_wl = req_json
                .get("whitelist_channels")
                .and_then(Value::as_str)
                .unwrap_or("");
            let mut wl_ids = Vec::new();
            for part in raw_wl.split([',', ' ', '\n']) {
                let p = part.trim();
                if p.is_empty() {
                    continue;
                }
                match p.parse::<u64>() {
                    Ok(id) if id > 0 => {
                        if !wl_ids.contains(&id) {
                            wl_ids.push(id);
                        }
                    }
                    _ => {
                        return Some(Err(format!(
                            "Whitelist Channel ID '{p}' tidak valid (pisahkan angka ID dengan koma)."
                        )));
                    }
                }
            }

            let label = {
                let Ok(mut s) = state.antiphish.write() else {
                    return Some(Err("Gagal menyimpan konfigurasi Anti-Phishing.".to_string()));
                };
                s.action = new_action;
                s.timeout_secs = timeout_secs;
                s.log_channel_id = log_channel_id;
                s.whitelist_channels = wl_ids;
                s.save();
                s.action.label(s.timeout_secs)
            };

            state.log(format!(
                "[Web UI] Updated Anti-Phishing config: action={label}, log_ch={log_channel_id:?}"
            ));
            Some(Ok(format!(
                "Pengaturan Anti-Phishing disimpan (Aksi: {label})."
            )))
        }
        "antiphish_clear_hashes" => {
            let n = state
                .antiphish
                .write()
                .map(|mut s| s.clear_all_hashes())
                .unwrap_or(0);
            state.log(format!("[Web UI] Cleared {n} Anti-Phishing dHash(es)."));
            Some(Ok(format!(
                "Menghapus {n} pola dHash dari database Anti-Phishing."
            )))
        }
        _ => None,
    }
}
