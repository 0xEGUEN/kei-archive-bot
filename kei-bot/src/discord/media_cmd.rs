use std::sync::Arc;

use reqwest::Client;
use serde_json::{json, Value};

use crate::{
    discord::rest::{edit_original_interaction, send_channel_reply, send_interaction_callback},
    media_search::{self, CachedMediaSearch},
    state::AppState,
};

pub fn build_media_card(
    cache_id: u64,
    cached: &CachedMediaSearch,
    idx: usize,
    requested_by: &str,
) -> Value {
    let total = cached.items.len();
    if total == 0 {
        return json!({
            "content": "⚪ Tidak ada hasil media ditemukan.",
            "flags": 64
        });
    }
    let cur_idx = idx % total;
    let item = &cached.items[cur_idx];
    let next_idx = (cur_idx + 1) % total;

    let kind_icon = if cached.is_gif { "🎞️" } else { "🖼️" };
    let kind_label = if cached.is_gif { "GIF" } else { "Gambar" };
    let title_extra = if item.title.is_empty() {
        String::new()
    } else {
        format!(" • {}", item.title)
    };
    let footer_raw = format!(
        "Sumber: {} • Hasil {}/{} • Diminta oleh {requested_by}{title_extra}",
        item.source,
        cur_idx + 1,
        total
    );
    let footer: String = footer_raw.chars().take(2040).collect();
    let title_raw = format!("{kind_icon} {}: {}", kind_label, cached.query);
    let title: String = if title_raw.chars().count() > 256 {
        format!("{}...", title_raw.chars().take(253).collect::<String>())
    } else {
        title_raw
    };

    let mut row_components = vec![json!({
        "type": 2,
        "style": 1,
        "label": if cached.is_gif { "🔀 GIF Lainnya" } else { "🔀 Gambar Lainnya" },
        "custom_id": format!("media:next:{cache_id}:{next_idx}"),
        "disabled": total <= 1
    })];
    if item.url.len() <= 512 {
        row_components.push(json!({
            "type": 2,
            "style": 5,
            "label": "🔗 Buka Asli",
            "url": item.url
        }));
    }

    json!({
        "embeds": [{
            "title": title,
            "color": if cached.is_gif { 0x5865F2u32 } else { 0xE67E22u32 },
            "image": { "url": item.url },
            "footer": { "text": footer }
        }],
        "components": [{
            "type": 1,
            "components": row_components
        }]
    })
}

fn get_opt_str<'a>(interaction: &'a Value, name: &str) -> Option<&'a str> {
    interaction
        .pointer("/data/options")
        .and_then(Value::as_array)?
        .iter()
        .find(|o| o.get("name").and_then(Value::as_str) == Some(name))
        .and_then(|o| o.get("value").and_then(Value::as_str))
}

pub async fn handle_media_slash(
    http: &Client,
    state: &Arc<AppState>,
    interaction: &Value,
    id: &str,
    token: &str,
    username: &str,
    name: &str,
) {
    let query = get_opt_str(interaction, "query").unwrap_or("").trim().to_string();
    let is_gif = name == "gif";
    let prefer_pinterest = get_opt_str(interaction, "source") == Some("pinterest");

    if query.is_empty() {
        let _ = send_interaction_callback(
            http,
            id,
            token,
            json!({
                "type": 4,
                "data": { "content": "❌ Masukkan kata kunci pencarian dulu!", "flags": 64 }
            }),
        )
        .await;
        return;
    }

    if send_interaction_callback(http, id, token, json!({ "type": 5 }))
        .await
        .is_err()
    {
        return;
    }
    let app_id = state.application_id.read().ok().and_then(|g| *g).unwrap_or(0);

    let res = if is_gif {
        media_search::search_gifs(http, &query).await
    } else {
        media_search::search_images(http, &query, prefer_pinterest).await
    };

    match res {
        Ok(items) => {
            let cached = CachedMediaSearch {
                query,
                is_gif,
                items,
            };
            let cache_id = state.cache_media_search(cached.clone());
            let card = build_media_card(cache_id, &cached, 0, username);
            edit_original_interaction(http, app_id, token, card).await;
        }
        Err(err) => {
            edit_original_interaction(
                http,
                app_id,
                token,
                json!({ "content": format!("❌ {err}") }),
            )
            .await;
        }
    }
}

pub async fn handle_media_component(
    http: &Client,
    state: &Arc<AppState>,
    id: &str,
    token: &str,
    username: &str,
    custom_id: &str,
) {
    let parts: Vec<&str> = custom_id.split(':').collect();
    if parts.len() != 4 || parts[1] != "next" {
        return;
    }
    let cache_id = parts[2].parse::<u64>().unwrap_or(0);
    let idx = parts[3].parse::<usize>().unwrap_or(0);

    let Some(cached) = state.get_media_search(cache_id) else {
        let _ = send_interaction_callback(
            http,
            id,
            token,
            json!({
                "type": 4,
                "data": { "content": "⌛ Hasil pencarian sudah kedaluwarsa, silakan cari ulang dengan `/gif` atau `/image`.", "flags": 64 }
            }),
        )
        .await;
        return;
    };

    let card = build_media_card(cache_id, &cached, idx, username);
    let _ = send_interaction_callback(http, id, token, json!({ "type": 7, "data": card })).await;
}

#[allow(clippy::too_many_arguments)]
pub async fn handle_media_mention(
    http: &Client,
    state: &Arc<AppState>,
    channel_id: &str,
    message_id: Option<&str>,
    author_name: &str,
    cleaned: &str,
) -> bool {
    let lower = cleaned.to_ascii_lowercase();
    let (is_gif, prefer_pinterest, query) = if matches!(
        lower.as_str(),
        "gif" | "tenor" | "pinterest" | "pin" | "image" | "gambar" | "img"
    ) {
        (lower == "gif" || lower == "tenor", lower == "pinterest" || lower == "pin", "")
    } else if let Some(q) = lower
        .strip_prefix("gif ")
        .and_then(|_| cleaned.get(4..))
        .map(str::trim)
    {
        (true, false, q)
    } else if let Some(q) = lower
        .strip_prefix("tenor ")
        .and_then(|_| cleaned.get(6..))
        .map(str::trim)
    {
        (true, false, q)
    } else if let Some(q) = lower
        .strip_prefix("pinterest ")
        .and_then(|_| cleaned.get(10..))
        .map(str::trim)
    {
        (false, true, q)
    } else if let Some(q) = lower
        .strip_prefix("pin ")
        .and_then(|_| cleaned.get(4..))
        .map(str::trim)
    {
        (false, true, q)
    } else if let Some(q) = lower
        .strip_prefix("image ")
        .and_then(|_| cleaned.get(6..))
        .map(str::trim)
    {
        (false, false, q)
    } else if let Some(q) = lower
        .strip_prefix("gambar ")
        .and_then(|_| cleaned.get(7..))
        .map(str::trim)
    {
        (false, false, q)
    } else if let Some(q) = lower
        .strip_prefix("img ")
        .and_then(|_| cleaned.get(4..))
        .map(str::trim)
    {
        (false, false, q)
    } else {
        return false;
    };

    if query.is_empty() {
        send_channel_reply(
            http,
            state,
            channel_id,
            message_id,
            json!({ "content": "Contoh: `@Bot gif anime wave`, `@Bot pinterest aesthetic`, atau `/gif` / `/image`." }),
        )
        .await;
        return true;
    }

    let res = if is_gif {
        media_search::search_gifs(http, query).await
    } else {
        media_search::search_images(http, query, prefer_pinterest).await
    };

    let payload = match res {
        Ok(items) => {
            let cached = CachedMediaSearch {
                query: query.to_string(),
                is_gif,
                items,
            };
            let cache_id = state.cache_media_search(cached.clone());
            build_media_card(cache_id, &cached, 0, author_name)
        }
        Err(err) => json!({ "content": format!("❌ {err}") }),
    };

    send_channel_reply(http, state, channel_id, message_id, payload).await;
    true
}
