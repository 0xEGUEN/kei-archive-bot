use std::time::Duration;

use reqwest::Client;
use serde_json::Value;
use tokio::time::timeout;

use crate::music::lavalink::url_encode;

const LRCLIB_SEARCH_URL: &str = "https://lrclib.net/api/search";
const MAX_CHARS_PER_PAGE: usize = 1650;

#[derive(Clone, Debug)]
pub struct LyricsResult {
    pub title: String,
    pub artist: String,
    pub pages: Vec<String>,
}

fn clean_song_query(raw: &str) -> String {
    let mut s = raw.split('|').next().unwrap_or(raw).to_string();
    // Remove common bracketed video/audio noise (UTF-8 char-boundary safe)
    for (open, close) in [('(', ')'), ('[', ']'), ('【', '】')] {
        while let Some(i) = s.find(open) {
            let after_open = i + open.len_utf8();
            if let Some(rel_j) = s[after_open..].find(close) {
                let end = after_open + rel_j + close.len_utf8();
                s.replace_range(i..end, " ");
            } else {
                break;
            }
        }
    }
    for noise in [
        "Nightcore - ",
        "nightcore - ",
        "Nightcore ",
        "nightcore ",
        "Official Music Video",
        "Official Video",
        "Official Audio",
        "Lyrics",
        "Lyric Video",
        "Subtitles",
    ] {
        s = s.replace(noise, " ");
    }
    s = s
        .split_whitespace()
        .filter(|w| !matches!(w.to_ascii_uppercase().as_str(), "HD" | "4K" | "MV"))
        .collect::<Vec<_>>()
        .join(" ");
    let cleaned = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if cleaned.len() >= 2 {
        cleaned
    } else {
        raw.trim().to_string()
    }
}

fn strip_synced_timestamps(synced: &str) -> String {
    synced
        .lines()
        .map(|line| {
            let trimmed = line.trim();
            if trimmed.starts_with('[') {
                if let Some(end) = trimmed.find(']') {
                    return trimmed[end + 1..].trim();
                }
            }
            trimmed
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn paginate_lyrics(text: &str) -> Vec<String> {
    let mut pages = Vec::new();
    let mut current = String::new();
    let mut current_chars: usize = 0;

    for raw_line in text.lines() {
        // Split oversized single lines safely on Unicode char boundaries
        let mut remaining = raw_line;
        while remaining.chars().count() > MAX_CHARS_PER_PAGE {
            let split_byte = remaining
                .char_indices()
                .nth(MAX_CHARS_PER_PAGE)
                .map(|(b, _)| b)
                .unwrap_or(remaining.len());
            let chunk = &remaining[..split_byte];
            if !current.trim().is_empty() {
                pages.push(current.trim().to_string());
                current.clear();
                current_chars = 0;
            }
            pages.push(chunk.trim().to_string());
            remaining = &remaining[split_byte..];
        }

        let line = remaining;
        let line_chars = line.chars().count();
        let extra_chars = if current.is_empty() {
            line_chars
        } else {
            1 + line_chars
        };

        if !current.is_empty() && current_chars + extra_chars > MAX_CHARS_PER_PAGE {
            pages.push(current.trim().to_string());
            current = line.to_string();
            current_chars = line_chars;
        } else {
            if !current.is_empty() {
                current.push('\n');
            }
            current.push_str(line);
            current_chars += extra_chars;
        }
    }

    if !current.trim().is_empty() {
        pages.push(current.trim().to_string());
    }

    if pages.is_empty() {
        pages.push("*Lirik kosong.*".to_string());
    }

    pages
}

pub async fn fetch_lyrics(http: &Client, raw_query: &str) -> Result<LyricsResult, String> {
    let cleaned = clean_song_query(raw_query);
    if cleaned.is_empty() {
        return Err("Masukkan judul lagu atau putar lagu dulu sebelum mencari lirik.".to_string());
    }

    let url = format!("{LRCLIB_SEARCH_URL}?q={}", url_encode(&cleaned));
    let resp = timeout(
        Duration::from_secs(10),
        http.get(&url)
            .header("User-Agent", "kei-archive-bot/1.0 (https://github.com/0xEGUEN/kei-archive-bot)")
            .send(),
    )
    .await
    .map_err(|_| "Pencarian lirik timeout (LRCLIB). Coba lagi sebentar.".to_string())?
    .map_err(|e| format!("Gagal menghubungi server lirik: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("Server lirik membalas HTTP {}.", resp.status()));
    }

    let items = timeout(Duration::from_secs(8), resp.json::<Value>())
        .await
        .map_err(|_| "Timeout membaca data lirik.".to_string())?
        .map_err(|e| format!("Gagal parsing respons lirik: {e}"))?;

    let arr = items
        .as_array()
        .ok_or_else(|| "Format respons lirik tidak sesuai.".to_string())?;

    for item in arr {
        let plain = item
            .get("plainLyrics")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);

        let synced = item
            .get("syncedLyrics")
            .and_then(Value::as_str)
            .map(strip_synced_timestamps)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let Some(body) = plain.or(synced) else {
            continue;
        };

        let title = item
            .get("trackName")
            .or_else(|| item.get("name"))
            .and_then(Value::as_str)
            .unwrap_or(&cleaned)
            .to_string();
        let artist = item
            .get("artistName")
            .and_then(Value::as_str)
            .unwrap_or("Unknown Artist")
            .to_string();

        return Ok(LyricsResult {
            title,
            artist,
            pages: paginate_lyrics(&body),
        });
    }

    Err(format!(
        "Lirik untuk **`{cleaned}`** tidak ditemukan. Coba ketik judul yang lebih singkat lewat `/lyrics <judul>`."
    ))
}
