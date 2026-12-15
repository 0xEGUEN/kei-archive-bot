use std::{
    collections::HashMap,
    fs,
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use reqwest::Client;
use serde_json::{json, Value};
use tokio::time::timeout;

use crate::{discord::rest::DISCORD_API, state::AppState};

pub const WARNS_FILE: &str = ".bin/warns.json";
const MAX_WARNS_PER_USER: usize = 25;
const MIN_TIMEOUT_SECS: u64 = 10;
const MAX_TIMEOUT_SECS: u64 = 28 * 24 * 3600; // Discord limit: 28 days

#[derive(Clone, Debug)]
pub struct WarnEntry {
    pub id: u64,
    pub reason: String,
    pub mod_name: String,
    pub mod_id: u64,
    pub timestamp: u64,
}

pub type WarnStore = HashMap<(u64, u64), Vec<WarnEntry>>;

pub fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn load_warns() -> WarnStore {
    let Ok(raw) = fs::read_to_string(WARNS_FILE) else {
        return HashMap::new();
    };
    let Ok(Value::Object(guilds)) = serde_json::from_str::<Value>(&raw) else {
        return HashMap::new();
    };

    let mut store: WarnStore = HashMap::new();
    for (gid_str, users_val) in guilds {
        let Ok(gid) = gid_str.parse::<u64>() else {
            continue;
        };
        let Some(users_obj) = users_val.as_object() else {
            continue;
        };
        for (uid_str, arr_val) in users_obj {
            let Ok(uid) = uid_str.parse::<u64>() else {
                continue;
            };
            let Some(arr) = arr_val.as_array() else {
                continue;
            };
            let list: Vec<WarnEntry> = arr
                .iter()
                .filter_map(|item| {
                    let id = item.get("id").and_then(Value::as_u64)?;
                    let reason = item
                        .get("reason")
                        .and_then(Value::as_str)?
                        .trim()
                        .to_string();
                    if reason.is_empty() {
                        return None;
                    }
                    let mod_name = item
                        .get("mod_name")
                        .and_then(Value::as_str)
                        .unwrap_or("Admin")
                        .to_string();
                    let mod_id = item.get("mod_id").and_then(Value::as_u64).unwrap_or(0);
                    let timestamp = item.get("timestamp").and_then(Value::as_u64).unwrap_or(0);
                    Some(WarnEntry {
                        id,
                        reason,
                        mod_name,
                        mod_id,
                        timestamp,
                    })
                })
                .take(MAX_WARNS_PER_USER)
                .collect();
            if !list.is_empty() {
                store.insert((gid, uid), list);
            }
        }
    }
    store
}

fn save_warns(store: &WarnStore) {
    let mut root = serde_json::Map::new();
    let mut by_guild: HashMap<u64, serde_json::Map<String, Value>> = HashMap::new();

    for ((gid, uid), entries) in store {
        if entries.is_empty() {
            continue;
        }
        let arr: Vec<Value> = entries
            .iter()
            .map(|e| {
                json!({
                    "id": e.id,
                    "reason": e.reason,
                    "mod_name": e.mod_name,
                    "mod_id": e.mod_id,
                    "timestamp": e.timestamp
                })
            })
            .collect();
        by_guild
            .entry(*gid)
            .or_default()
            .insert(uid.to_string(), Value::Array(arr));
    }

    for (gid, users_map) in by_guild {
        root.insert(gid.to_string(), Value::Object(users_map));
    }

    if let Some(parent) = Path::new(WARNS_FILE).parent() {
        let _ = fs::create_dir_all(parent);
    }
    let tmp = format!("{WARNS_FILE}.tmp");
    if fs::write(&tmp, Value::Object(root).to_string()).is_ok() {
        let _ = fs::rename(&tmp, WARNS_FILE);
    }
}

pub fn add_warn(
    state: &AppState,
    guild_id: u64,
    user_id: u64,
    reason: &str,
    mod_name: &str,
    mod_id: u64,
) -> (WarnEntry, usize) {
    let clean_reason: String = reason.trim().chars().take(300).collect();
    let mut guard = state.mod_warns.write().expect("mod_warns lock poisoned");
    let list = guard.entry((guild_id, user_id)).or_default();
    let next_id = list.iter().map(|w| w.id).max().unwrap_or(0) + 1;
    let entry = WarnEntry {
        id: next_id,
        reason: clean_reason,
        mod_name: mod_name.chars().take(48).collect(),
        mod_id,
        timestamp: now_unix_secs(),
    };
    list.push(entry.clone());
    while list.len() > MAX_WARNS_PER_USER {
        list.remove(0);
    }
    let total = list.len();
    save_warns(&guard);
    (entry, total)
}

pub fn list_warns(state: &AppState, guild_id: u64, user_id: u64) -> Vec<WarnEntry> {
    state
        .mod_warns
        .read()
        .ok()
        .and_then(|g| g.get(&(guild_id, user_id)).cloned())
        .unwrap_or_default()
}

pub fn pop_last_warn(state: &AppState, guild_id: u64, user_id: u64) -> Option<(WarnEntry, usize)> {
    let mut guard = state.mod_warns.write().ok()?;
    let list = guard.get_mut(&(guild_id, user_id))?;
    let removed = list.pop()?;
    let remaining = list.len();
    if remaining == 0 {
        guard.remove(&(guild_id, user_id));
    }
    save_warns(&guard);
    Some((removed, remaining))
}

pub fn clear_warns(state: &AppState, guild_id: u64, user_id: u64) -> usize {
    let Ok(mut guard) = state.mod_warns.write() else {
        return 0;
    };
    let count = guard.remove(&(guild_id, user_id)).map(|v| v.len()).unwrap_or(0);
    if count > 0 {
        save_warns(&guard);
    }
    count
}

/// Parses duration strings like `30s`, `10m`, `2h`, `1d`, `1w`, `1h30m`, or plain minutes (`15`).
pub fn parse_timeout_duration(raw: &str) -> Result<u64, String> {
    let trimmed = raw.trim().to_ascii_lowercase().replace(' ', "");
    if trimmed.is_empty() {
        return Err("Durasi tidak boleh kosong (contoh: `10m`, `1h`, `1d`).".to_string());
    }

    if let Ok(mins) = trimmed.parse::<u64>() {
        let secs = mins.saturating_mul(60);
        return validate_timeout_secs(secs);
    }

    let mut total_secs: u64 = 0;
    let mut num_buf = String::new();
    for ch in trimmed.chars() {
        if ch.is_ascii_digit() {
            num_buf.push(ch);
            continue;
        }
        if num_buf.is_empty() {
            return Err(format!("Format durasi `{raw}` tidak valid (contoh: `10m`, `1h30m`, `1d`)."));
        }
        let val = num_buf
            .parse::<u64>()
            .map_err(|_| format!("Angka durasi `{raw}` terlalu besar."))?;
        num_buf.clear();
        let mult: u64 = match ch {
            's' => 1,
            'm' => 60,
            'h' | 'j' => 3600,
            'd' => 86_400,
            'w' => 604_800,
            _ => {
                return Err(format!(
                    "Satuan `{ch}` tidak dikenal. Gunakan `s` (detik), `m` (menit), `h` (jam), `d` (hari), atau `w` (minggu)."
                ));
            }
        };
        total_secs = total_secs.saturating_add(val.saturating_mul(mult));
    }

    if !num_buf.is_empty() {
        return Err(format!(
            "Format durasi `{raw}` kurang satuan waktu di akhir (contoh: `10m`, `1h`, `1d`)."
        ));
    }

    validate_timeout_secs(total_secs)
}

fn validate_timeout_secs(secs: u64) -> Result<u64, String> {
    if secs < MIN_TIMEOUT_SECS {
        return Err(format!("Durasi timeout minimal `{MIN_TIMEOUT_SECS} detik`."));
    }
    if secs > MAX_TIMEOUT_SECS {
        return Err("Durasi timeout maksimal dari Discord adalah `28 hari` (`28d`).".to_string());
    }
    Ok(secs)
}

pub fn format_duration_human(total_secs: u64) -> String {
    let mut rem = total_secs;
    let days = rem / 86_400;
    rem %= 86_400;
    let hours = rem / 3600;
    rem %= 3600;
    let mins = rem / 60;
    let secs = rem % 60;

    let mut parts = Vec::new();
    if days > 0 {
        parts.push(format!("{days} hari"));
    }
    if hours > 0 {
        parts.push(format!("{hours} jam"));
    }
    if mins > 0 {
        parts.push(format!("{mins} menit"));
    }
    if secs > 0 || parts.is_empty() {
        parts.push(format!("{secs} detik"));
    }
    parts.join(" ")
}

/// Converts Unix timestamp (seconds since 1970-01-01) to `YYYY-MM-DDTHH:MM:SSZ` using Howard Hinnant's algorithm.
pub fn unix_to_iso8601_utc(unix_secs: u64) -> String {
    let secs_of_day = (unix_secs % 86_400) as u32;
    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;
    let second = secs_of_day % 60;

    let z = (unix_secs / 86_400) as i64 + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };

    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}Z")
}

pub fn percent_encode_audit_reason(raw: &str) -> String {
    let bounded: String = raw.trim().chars().take(500).collect();
    let mut out = String::with_capacity(bounded.len());
    for b in bounded.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(*b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

fn format_discord_mod_error(status: reqwest::StatusCode, body: &str, action_label: &str) -> String {
    let msg = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| v.get("message").and_then(Value::as_str).map(String::from))
        .unwrap_or_default();
    let code = status.as_u16();
    if code == 403 {
        return format!(
            "🔒 Bot tidak punya izin untuk **{action_label}** user ini (pastikan bot punya permission yang sesuai dan posisi **Role Bot berada di atas role target**)."
        );
    }
    if code == 404 {
        return "❌ User atau data ban tidak ditemukan di server ini.".to_string();
    }
    if msg.is_empty() {
        format!("❌ Gagal {action_label} ({status}).")
    } else {
        format!("❌ Gagal {action_label} ({status}): {msg}")
    }
}

pub async fn kick_member(
    http: &Client,
    state: &AppState,
    guild_id: u64,
    user_id: u64,
    reason: &str,
) -> Result<(), String> {
    let url = format!("{DISCORD_API}/guilds/{guild_id}/members/{user_id}");
    let encoded_reason = percent_encode_audit_reason(reason);
    let resp = timeout(
        Duration::from_secs(10),
        http.delete(&url)
            .header("Authorization", format!("Bot {}", state.config.token))
            .header("X-Audit-Log-Reason", encoded_reason)
            .send(),
    )
    .await
    .map_err(|_| "⏱️ Request kick ke Discord timeout.".to_string())?
    .map_err(|e| format!("❌ Gagal menghubungi Discord API: {e}"))?;

    if resp.status().is_success() {
        Ok(())
    } else {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        Err(format_discord_mod_error(status, &body, "kick"))
    }
}

pub async fn ban_member(
    http: &Client,
    state: &AppState,
    guild_id: u64,
    user_id: u64,
    delete_message_days: u64,
    reason: &str,
) -> Result<(), String> {
    let url = format!("{DISCORD_API}/guilds/{guild_id}/bans/{user_id}");
    let encoded_reason = percent_encode_audit_reason(reason);
    let delete_seconds = delete_message_days.min(7).saturating_mul(86_400);
    let body = json!({ "delete_message_seconds": delete_seconds });

    let resp = timeout(
        Duration::from_secs(10),
        http.put(&url)
            .header("Authorization", format!("Bot {}", state.config.token))
            .header("X-Audit-Log-Reason", encoded_reason)
            .json(&body)
            .send(),
    )
    .await
    .map_err(|_| "⏱️ Request ban ke Discord timeout.".to_string())?
    .map_err(|e| format!("❌ Gagal menghubungi Discord API: {e}"))?;

    if resp.status().is_success() {
        Ok(())
    } else {
        let status = resp.status();
        let err_body = resp.text().await.unwrap_or_default();
        Err(format_discord_mod_error(status, &err_body, "ban"))
    }
}

pub async fn unban_member(
    http: &Client,
    state: &AppState,
    guild_id: u64,
    user_id: u64,
    reason: &str,
) -> Result<(), String> {
    let url = format!("{DISCORD_API}/guilds/{guild_id}/bans/{user_id}");
    let encoded_reason = percent_encode_audit_reason(reason);

    let resp = timeout(
        Duration::from_secs(10),
        http.delete(&url)
            .header("Authorization", format!("Bot {}", state.config.token))
            .header("X-Audit-Log-Reason", encoded_reason)
            .send(),
    )
    .await
    .map_err(|_| "⏱️ Request unban ke Discord timeout.".to_string())?
    .map_err(|e| format!("❌ Gagal menghubungi Discord API: {e}"))?;

    if resp.status().is_success() {
        Ok(())
    } else {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        Err(format_discord_mod_error(status, &body, "unban"))
    }
}

pub async fn set_member_timeout(
    http: &Client,
    state: &AppState,
    guild_id: u64,
    user_id: u64,
    until_iso8601: Option<&str>,
    reason: &str,
) -> Result<(), String> {
    let url = format!("{DISCORD_API}/guilds/{guild_id}/members/{user_id}");
    let encoded_reason = percent_encode_audit_reason(reason);
    let body = match until_iso8601 {
        Some(ts) => json!({ "communication_disabled_until": ts }),
        None => json!({ "communication_disabled_until": Value::Null }),
    };

    let resp = timeout(
        Duration::from_secs(10),
        http.patch(&url)
            .header("Authorization", format!("Bot {}", state.config.token))
            .header("X-Audit-Log-Reason", encoded_reason)
            .json(&body)
            .send(),
    )
    .await
    .map_err(|_| "⏱️ Request timeout ke Discord gagal (timeout HTTP).".to_string())?
    .map_err(|e| format!("❌ Gagal menghubungi Discord API: {e}"))?;

    if resp.status().is_success() {
        Ok(())
    } else {
        let status = resp.status();
        let err_body = resp.text().await.unwrap_or_default();
        let label = if until_iso8601.is_some() {
            "timeout"
        } else {
            "lepas timeout"
        };
        Err(format_discord_mod_error(status, &err_body, label))
    }
}

#[cfg(test)]
mod tests {
    use super::{
        format_duration_human, parse_timeout_duration, percent_encode_audit_reason,
        unix_to_iso8601_utc,
    };

    #[test]
    fn parses_various_timeout_durations() {
        assert_eq!(parse_timeout_duration("30s").unwrap(), 30);
        assert_eq!(parse_timeout_duration("10m").unwrap(), 600);
        assert_eq!(parse_timeout_duration("1h30m").unwrap(), 5400);
        assert_eq!(parse_timeout_duration("1d").unwrap(), 86_400);
        assert_eq!(parse_timeout_duration("1w").unwrap(), 604_800);
        assert_eq!(parse_timeout_duration("15").unwrap(), 900);
        assert!(parse_timeout_duration("5s").is_err());
        assert!(parse_timeout_duration("29d").is_err());
        assert!(parse_timeout_duration("abc").is_err());
    }

    #[test]
    fn converts_unix_to_iso8601_utc_accurately() {
        assert_eq!(unix_to_iso8601_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(unix_to_iso8601_utc(1_700_000_000), "2023-11-14T22:13:20Z");
        assert_eq!(unix_to_iso8601_utc(1_709_164_800), "2024-02-29T00:00:00Z"); // leap day
    }

    #[test]
    fn formats_duration_and_encodes_audit_reason() {
        assert_eq!(format_duration_human(5400), "1 jam 30 menit");
        assert_eq!(
            percent_encode_audit_reason("Spam chat! #1"),
            "Spam%20chat%21%20%231"
        );
    }
}
