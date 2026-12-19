use std::time::Duration;

use reqwest::Client;
use serde_json::Value;
use tokio::time::timeout;

use crate::{
    ai_media::safe_https_get,
    music::{lavalink, ResolvedInput},
    state::{AppState, Track},
};

const MAX_SPOTIFY_HTML_BYTES: usize = 2 * 1024 * 1024;
const MAX_SPOTIFY_OEMBED_BYTES: usize = 256 * 1024;

pub fn normalize_spotify_uri(query: &str) -> Option<String> {
    let trimmed = query.trim();
    let rest = trimmed.strip_prefix("spotify:")?;
    let mut parts = rest.split(':');
    let kind = parts.next()?;
    if !matches!(kind, "track" | "album" | "playlist") {
        return None;
    }
    let id = parts.next()?.trim();
    if parts.next().is_some() || id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    Some(format!("https://open.spotify.com/{kind}/{id}"))
}

pub fn is_spotify_url(query: &str) -> bool {
    if normalize_spotify_uri(query).is_some() {
        return true;
    }
    let trimmed = query.trim();
    if trimmed.contains('\\') || trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let rest = if let Some(r) = trimmed.strip_prefix("https://") {
        r
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        r
    } else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.contains('@') {
        return false;
    }
    let host = authority.to_ascii_lowercase();
    matches!(
        host.as_str(),
        "open.spotify.com" | "spotify.link" | "spoti.fi" | "spotify.app.link"
    )
}

fn parse_spotify_kind_and_id(url: &str) -> Option<(&'static str, String)> {
    let normalized = normalize_spotify_uri(url);
    let target = normalized.as_deref().unwrap_or(url);
    if !is_spotify_url(target) {
        return None;
    }
    let clean = target
        .split('?')
        .next()
        .unwrap_or(target)
        .split('#')
        .next()
        .unwrap_or(target);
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
                if !id_clean.is_empty() && id_clean.chars().all(|c| c.is_ascii_alphanumeric()) {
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
    let mut final_url = normalize_spotify_uri(raw_url).unwrap_or_else(|| {
        let trimmed = raw_url.trim();
        if let Some(rest) = trimmed.strip_prefix("http://") {
            format!("https://{rest}")
        } else {
            trimmed.to_string()
        }
    });

    if parse_spotify_kind_and_id(&final_url).is_none() {
        if !is_spotify_url(&final_url) {
            return Err("Link Spotify tidak valid.".to_string());
        }
        if let Ok(r) = safe_https_get(
            &final_url,
            Duration::from_secs(10),
            &[("User-Agent", "Mozilla/5.0")],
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
    let resp = safe_https_get(
        &embed_url,
        Duration::from_secs(12),
        &[("User-Agent", "Mozilla/5.0")],
    )
    .await
    .map_err(|e| format!("Gagal mengakses Spotify: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!(
            "Spotify mengembalikan HTTP {} saat membaca metadata.",
            resp.status()
        ));
    }
    if resp
        .content_length()
        .is_some_and(|l| l > MAX_SPOTIFY_HTML_BYTES as u64)
    {
        return Err("Respons halaman Spotify terlalu besar.".to_string());
    }
    let bytes = timeout(Duration::from_secs(12), resp.bytes())
        .await
        .map_err(|_| "Timeout saat membaca halaman Spotify".to_string())?
        .map_err(|e| format!("Gagal membaca halaman Spotify: {e}"))?;
    if bytes.len() > MAX_SPOTIFY_HTML_BYTES {
        return Err("Respons halaman Spotify terlalu besar.".to_string());
    }
    let html = String::from_utf8_lossy(&bytes);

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
                let oembed_url = format!(
                    "https://open.spotify.com/oembed?url={}",
                    lavalink::url_encode(&final_url)
                );
                let title = match safe_https_get(&oembed_url, Duration::from_secs(10), &[]).await {
                    Ok(r) if r.status().is_success() => {
                        match timeout(Duration::from_secs(8), r.bytes()).await {
                            Ok(Ok(b)) if b.len() <= MAX_SPOTIFY_OEMBED_BYTES => {
                                serde_json::from_slice::<Value>(&b)
                                    .ok()
                                    .and_then(|v| {
                                        v.get("title").and_then(Value::as_str).map(String::from)
                                    })
                                    .unwrap_or_default()
                            }
                            _ => String::new(),
                        }
                    }
                    _ => String::new(),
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
            let total_items = track_items.len();
            for item in track_items.iter().take(50) {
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
                    .filter(|&ms| ms > 0)
                    .map(|ms| (ms / 1000).max(1));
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

                let item_url = item
                    .get("uri")
                    .and_then(Value::as_str)
                    .and_then(|u| u.strip_prefix("spotify:track:"))
                    .filter(|tid| !tid.is_empty() && tid.chars().all(|c| c.is_ascii_alphanumeric()))
                    .map(|tid| format!("https://open.spotify.com/track/{tid}"))
                    .unwrap_or_else(|| final_url.clone());

                tracks.push(Track {
                    title,
                    author: display_author,
                    thumbnail: None,
                    webpage_url: item_url,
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

            let display_name = if total_items > tracks.len() {
                state.log(format!(
                    "[Music] Spotify '{list_name}' memiliki {total_items} lagu; memuat {} lagu pertama.",
                    tracks.len()
                ));
                format!("{list_name} ({}/{total_items} lagu)", tracks.len())
            } else {
                state.log(format!(
                    "[Music] Loaded {} track(s) from Spotify '{list_name}' (lazy resolve).",
                    tracks.len()
                ));
                list_name
            };
            Ok(ResolvedInput::Playlist {
                name: display_name,
                tracks,
            })
        }
        _ => Err("Jenis link Spotify tidak didukung.".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        extract_next_data_json, is_spotify_url, normalize_spotify_uri, parse_spotify_kind_and_id,
    };

    #[test]
    fn normalizes_valid_spotify_uris() {
        assert_eq!(
            normalize_spotify_uri("spotify:track:4uLU6hMCjMI75M1A2tKUQC").as_deref(),
            Some("https://open.spotify.com/track/4uLU6hMCjMI75M1A2tKUQC")
        );
        assert_eq!(
            normalize_spotify_uri("spotify:playlist:37i9dQZF1DXcBWIGoYBM5M").as_deref(),
            Some("https://open.spotify.com/playlist/37i9dQZF1DXcBWIGoYBM5M")
        );
        assert!(normalize_spotify_uri("spotify:user:12345").is_none());
        assert!(normalize_spotify_uri("spotify:track:abc/def").is_none());
        assert!(normalize_spotify_uri("spotify:track:abc:extra").is_none());
    }

    #[test]
    fn validates_spotify_urls_and_parses_kind_and_id() {
        assert!(is_spotify_url("https://open.spotify.com/track/4uLU6hMCjMI75M1A2tKUQC"));
        assert!(is_spotify_url("https://spotify.link/abc123"));
        assert!(is_spotify_url("spotify:album:1DFixLWuPkv3KT3TnV35m3"));
        assert!(!is_spotify_url("https://open.spotify.com\\evil.com/track/abc"));
        assert!(!is_spotify_url("https://evil.com/open.spotify.com/track/abc"));

        assert_eq!(
            parse_spotify_kind_and_id("https://open.spotify.com/intl-id/track/4uLU6hMCjMI75M1A2tKUQC?si=xyz"),
            Some(("track", "4uLU6hMCjMI75M1A2tKUQC".to_string()))
        );
        assert_eq!(
            parse_spotify_kind_and_id("spotify:playlist:37i9dQZF1DXcBWIGoYBM5M"),
            Some(("playlist", "37i9dQZF1DXcBWIGoYBM5M".to_string()))
        );
    }

    #[test]
    fn extracts_next_data_script_json() {
        let html = r#"<html><body><script id="__NEXT_DATA__" type="application/json">{"props":{"ok":true}}</script></body></html>"#;
        let parsed = extract_next_data_json(html).expect("should parse __NEXT_DATA__");
        assert_eq!(parsed.pointer("/props/ok").and_then(|v| v.as_bool()), Some(true));
    }
}
