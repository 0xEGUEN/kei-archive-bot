use std::time::Duration;

use reqwest::Client;
use serde_json::Value;
use tokio::time::timeout;

use crate::{
    music::{lavalink, ResolvedInput},
    state::{AppState, Track},
};

pub fn is_spotify_url(query: &str) -> bool {
    let lower = query.to_ascii_lowercase();
    lower.contains("open.spotify.com/")
        || lower.contains("spotify.link/")
        || lower.contains("spoti.fi/")
        || lower.contains("spotify.app.link/")
}

fn parse_spotify_kind_and_id(url: &str) -> Option<(&'static str, String)> {
    let clean = url
        .split('?')
        .next()
        .unwrap_or(url)
        .split('#')
        .next()
        .unwrap_or(url);
    let segments: Vec<&str> = clean.split('/').filter(|s| !s.is_empty()).collect();
    for (i, seg) in segments.iter().enumerate() {
        let kind = match *seg {
            "track" => Some("track"),
            "album" => Some("album"),
            "playlist" => Some("playlist"),
            _ => None,
        };
        if let Some(k) = kind {
            if let Some(id) = segments.get(i + 1) {
                let id_clean = id.trim();
                if !id_clean.is_empty() {
                    return Some((k, id_clean.to_string()));
                }
            }
        }
    }
    None
}

fn extract_next_data_json(html: &str) -> Option<Value> {
    let marker = "<script id=\"__NEXT_DATA__\"";
    let start = html.find(marker)?;
    let after_tag = &html[start..];
    let gt = after_tag.find('>')? + 1;
    let body = &after_tag[gt..];
    let end = body.find("</script>")?;
    serde_json::from_str::<Value>(&body[..end]).ok()
}

pub async fn resolve_spotify_input(
    http: &Client,
    state: &AppState,
    raw_url: &str,
    requested_by: String,
    requested_by_id: Option<u64>,
) -> Result<ResolvedInput, String> {
    let mut final_url = raw_url.to_string();

    if parse_spotify_kind_and_id(&final_url).is_none() {
        if let Ok(Ok(r)) = timeout(
            Duration::from_secs(12),
            http.get(&final_url)
                .header("User-Agent", "Mozilla/5.0")
                .send(),
        )
        .await
        {
            final_url = r.url().to_string();
        }
    }

    let (kind, id) = parse_spotify_kind_and_id(&final_url).ok_or_else(|| {
        "Link Spotify tidak dikenali (gunakan link track, album, atau playlist Spotify)."
            .to_string()
    })?;

    let embed_url = format!("https://open.spotify.com/embed/{kind}/{id}");
    let html = timeout(
        Duration::from_secs(15),
        http.get(&embed_url)
            .header("User-Agent", "Mozilla/5.0")
            .send(),
    )
    .await
    .map_err(|_| "Timeout saat mengambil metadata Spotify".to_string())?
    .map_err(|e| format!("Gagal mengakses Spotify: {e}"))?
    .text()
    .await
    .map_err(|e| format!("Gagal membaca halaman Spotify: {e}"))?;

    let next_data = extract_next_data_json(&html);
    let entity = next_data
        .as_ref()
        .and_then(|v| v.pointer("/props/pageProps/state/data/entity"));

    match kind {
        "track" => {
            let (title, artists) = if let Some(ent) = entity {
                let name = ent
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .replace('\u{00A0}', " ");
                let artist_list: Vec<String> = ent
                    .get("artists")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|a| a.get("name").and_then(Value::as_str))
                            .map(|s| s.replace('\u{00A0}', " "))
                            .collect()
                    })
                    .unwrap_or_default();
                (name, artist_list.join(", "))
            } else {
                let oembed_url = format!("https://open.spotify.com/oembed?url={final_url}");
                let title = match http.get(&oembed_url).send().await {
                    Ok(r) => r
                        .json::<Value>()
                        .await
                        .ok()
                        .and_then(|v| v.get("title").and_then(Value::as_str).map(String::from))
                        .unwrap_or_default(),
                    Err(_) => String::new(),
                };
                (title, String::new())
            };

            if title.is_empty() {
                return Err("Gagal mengambil judul lagu dari link Spotify tersebut.".to_string());
            }

            let search_query = if artists.is_empty() {
                format!("{title} audio")
            } else {
                format!("{artists} - {title} audio")
            };

            state.log(format!(
                "[Music] Spotify track detected: '{title}' by '{artists}' -> searching via Lavalink..."
            ));
            let resolved =
                lavalink::load_tracks(http, state, &search_query, requested_by, requested_by_id)
                    .await?;
            let mut track = match resolved {
                ResolvedInput::Single(t) => t,
                ResolvedInput::Playlist { mut tracks, .. } => tracks
                    .drain(..)
                    .next()
                    .ok_or_else(|| "Gagal menemukan lagu Spotify di Lavalink.".to_string())?,
            };
            track.title = title;
            if !artists.is_empty() {
                track.author = artists;
            }
            track.webpage_url = final_url;
            Ok(ResolvedInput::Single(track))
        }
        "album" | "playlist" => {
            let ent = entity.ok_or_else(|| {
                "Gagal membaca daftar lagu Spotify (pastikan playlist bersifat publik).".to_string()
            })?;
            let list_name = ent
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("Spotify Playlist")
                .replace('\u{00A0}', " ");
            let track_items = ent
                .get("trackList")
                .and_then(Value::as_array)
                .ok_or_else(|| "Daftar lagu Spotify kosong atau privat.".to_string())?;

            let mut tracks = Vec::new();
            for item in track_items.iter().take(25) {
                let Some(t) = item.get("title").and_then(Value::as_str) else {
                    continue;
                };
                let title = t.replace('\u{00A0}', " ");
                let artist = item
                    .get("subtitle")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .replace('\u{00A0}', " ");
                let dur_secs = item
                    .get("duration")
                    .and_then(Value::as_u64)
                    .map(|ms| ms / 1000);
                let display_author = if artist.is_empty() {
                    "Spotify".to_string()
                } else {
                    artist.clone()
                };
                let search_q = if artist.is_empty() {
                    format!("{title} audio")
                } else {
                    format!("{artist} - {title} audio")
                };

                tracks.push(Track {
                    title,
                    author: display_author,
                    thumbnail: None,
                    webpage_url: final_url.clone(),
                    encoded: None,
                    lazy_query: Some(search_q),
                    duration_secs: dur_secs,
                    requested_by: requested_by.clone(),
                    requested_by_id,
                });
            }

            if tracks.is_empty() {
                return Err(
                    "Tidak ada lagu yang bisa dibaca dari link Spotify tersebut.".to_string(),
                );
            }

            state.log(format!(
                "[Music] Loaded {} track(s) from Spotify '{list_name}' (lazy resolve).",
                tracks.len()
            ));
            Ok(ResolvedInput::Playlist {
                name: list_name,
                tracks,
            })
        }
        _ => Err("Jenis link Spotify tidak didukung.".to_string()),
    }
}
