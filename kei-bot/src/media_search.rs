use std::{collections::HashSet, time::Duration};

use reqwest::Client;
use serde_json::Value;
use tokio::time::timeout;

use crate::ai_media::{is_safe_public_media_url, safe_external_http_client};

const BROWSER_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const MAX_HTML_BYTES: usize = 2 * 1024 * 1024;
const MAX_RESULTS: usize = 15;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaSearchItem {
    pub url: String,
    pub source: &'static str,
    pub title: String,
}

#[derive(Clone, Debug)]
pub struct CachedMediaSearch {
    pub query: String,
    pub is_gif: bool,
    pub items: Vec<MediaSearchItem>,
}

pub fn url_encode_component(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.trim().as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(*b as char);
        } else if *b == b' ' {
            out.push('+');
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

fn tenor_slug(query: &str) -> String {
    let mut slug = String::new();
    let mut last_dash = true;
    for ch in query.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash {
            slug.push('-');
            last_dash = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.is_empty() {
        "reaction".to_string()
    } else {
        slug
    }
}

pub fn extract_tenor_gifs_from_html(html: &str) -> Vec<MediaSearchItem> {
    let normalized = html.replace("\\/", "/").replace("\\u002F", "/");
    let mut items = Vec::new();
    let mut seen_ids = HashSet::new();

    for prefix in ["https://media1.tenor.com/m/", "https://media.tenor.com/"] {
        let mut cursor = 0usize;
        while let Some(rel) = normalized[cursor..].find(prefix) {
            let start = cursor + rel;
            let rest = &normalized[start..];
            let end = rest
                .find(['"', '\'', '<', '>', ' ', '\\', ')', ']'])
                .unwrap_or(rest.len());
            let candidate = &rest[..end];
            cursor = start + prefix.len();

            if !candidate.to_ascii_lowercase().ends_with(".gif") {
                continue;
            }
            if !is_safe_public_media_url(candidate) {
                continue;
            }
            let after_prefix = &candidate[prefix.len()..];
            let id_seg = after_prefix.split('/').next().unwrap_or("");
            // Strip Tenor's quality suffix (AAAAC / AAAAM) to deduplicate variants of the same GIF
            let base_id = if id_seg.is_ascii() && id_seg.len() > 5 {
                &id_seg[..id_seg.len() - 5]
            } else {
                id_seg
            };
            if base_id.is_empty() || !seen_ids.insert(base_id.to_string()) {
                continue;
            }
            let raw_title = after_prefix
                .rsplit('/')
                .next()
                .unwrap_or("Tenor GIF")
                .trim_end_matches(".gif")
                .replace('-', " ");
            items.push(MediaSearchItem {
                url: candidate.to_string(),
                source: "Tenor",
                title: raw_title.chars().take(80).collect(),
            });
            if items.len() >= MAX_RESULTS {
                return items;
            }
        }
    }
    items
}

fn unescape_html_basic(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("\\/", "/")
        .replace("\\u002F", "/")
}

pub fn extract_bing_image_urls(html: &str, prefer_pinterest: bool) -> Vec<MediaSearchItem> {
    let decoded = unescape_html_basic(html);
    let mut pinterest_items = Vec::new();
    let mut other_items = Vec::new();
    let mut seen = HashSet::new();

    let marker = "\"murl\":\"";
    let mut cursor = 0usize;
    while let Some(rel) = decoded[cursor..].find(marker) {
        let start = cursor + rel + marker.len();
        let Some(end_rel) = decoded[start..].find('"') else {
            break;
        };
        let url = decoded[start..start + end_rel].trim();
        cursor = start + end_rel + 1;

        if !is_safe_public_media_url(url) {
            continue;
        }
        let path_low = url.split('?').next().unwrap_or(url).to_ascii_lowercase();
        let is_img = path_low.ends_with(".jpg")
            || path_low.ends_with(".jpeg")
            || path_low.ends_with(".png")
            || path_low.ends_with(".webp")
            || path_low.ends_with(".gif");
        if !is_img || !seen.insert(url.to_string()) {
            continue;
        }

        let is_pin = url.contains("pinimg.com");
        let item = MediaSearchItem {
            url: url.to_string(),
            source: if is_pin { "Pinterest" } else { "Bing Images" },
            title: String::new(),
        };
        if is_pin {
            pinterest_items.push(item);
        } else {
            other_items.push(item);
        }
        if pinterest_items.len() + other_items.len() >= MAX_RESULTS * 2 {
            break;
        }
    }

    if prefer_pinterest && !pinterest_items.is_empty() {
        pinterest_items.truncate(MAX_RESULTS);
        return pinterest_items;
    }

    let mut combined = pinterest_items;
    combined.extend(other_items);
    combined.truncate(MAX_RESULTS);
    combined
}

async fn fetch_html_limited(_http: &Client, url: &str) -> Result<String, String> {
    if !is_safe_public_media_url(url) {
        return Err("URL pencarian media tidak valid.".to_string());
    }
    let safe_http = safe_external_http_client();
    let resp = timeout(
        Duration::from_secs(9),
        safe_http
            .get(url)
            .header("User-Agent", BROWSER_UA)
            .header("Accept", "text/html,application/xhtml+xml")
            .header("Accept-Language", "en-US,en;q=0.9,id;q=0.8")
            .send(),
    )
    .await
    .map_err(|_| "Timeout menghubungi server pencarian media.".to_string())?
    .map_err(|e| format!("Gagal terhubung: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status()));
    }
    if !is_safe_public_media_url(resp.url().as_str()) {
        return Err("Redirect pencarian media diblokir.".to_string());
    }
    let bytes = timeout(Duration::from_secs(9), resp.bytes())
        .await
        .map_err(|_| "Timeout membaca hasil pencarian.".to_string())?
        .map_err(|e| format!("Gagal membaca respons: {e}"))?;
    let capped = if bytes.len() > MAX_HTML_BYTES {
        &bytes[..MAX_HTML_BYTES]
    } else {
        &bytes[..]
    };
    Ok(String::from_utf8_lossy(capped).into_owned())
}

async fn search_nekos_best(http: &Client, query: &str, is_gif: bool) -> Vec<MediaSearchItem> {
    let media_type = if is_gif { 2 } else { 1 };
    let url = format!(
        "https://nekos.best/api/v2/search?query={}&type={media_type}&amount=10",
        url_encode_component(query)
    );
    let Ok(Ok(resp)) = timeout(
        Duration::from_secs(7),
        http.get(&url).header("User-Agent", "kei-archive-bot/1.0").send(),
    )
    .await
    else {
        return Vec::new();
    };
    if !resp.status().is_success() {
        return Vec::new();
    }
    let Ok(Ok(val)) = timeout(Duration::from_secs(7), resp.json::<Value>()).await else {
        return Vec::new();
    };
    let Some(arr) = val.get("results").and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| {
            let u = item.get("url").and_then(Value::as_str)?;
            if !is_safe_public_media_url(u) {
                return None;
            }
            let title = item
                .get("anime_name")
                .and_then(Value::as_str)
                .unwrap_or("Nekos.best")
                .to_string();
            Some(MediaSearchItem {
                url: u.to_string(),
                source: "Nekos.best",
                title,
            })
        })
        .take(MAX_RESULTS)
        .collect()
}

async fn search_wikimedia_images(http: &Client, query: &str) -> Vec<MediaSearchItem> {
    let q = format!("{query} filetype:bitmap");
    let url = format!(
        "https://commons.wikimedia.org/w/api.php?action=query&generator=search&gsrnamespace=6&gsrsearch={}&gsrlimit=10&prop=imageinfo&iiprop=url|mime&format=json",
        url_encode_component(&q)
    );
    let Ok(Ok(resp)) = timeout(
        Duration::from_secs(7),
        http.get(&url).header("User-Agent", "kei-archive-bot/1.0").send(),
    )
    .await
    else {
        return Vec::new();
    };
    if !resp.status().is_success() {
        return Vec::new();
    }
    let Ok(Ok(val)) = timeout(Duration::from_secs(7), resp.json::<Value>()).await else {
        return Vec::new();
    };
    let Some(pages) = val.pointer("/query/pages").and_then(Value::as_object) else {
        return Vec::new();
    };
    pages
        .values()
        .filter_map(|p| {
            let info = p.pointer("/imageinfo/0")?;
            let mime = info.get("mime").and_then(Value::as_str).unwrap_or("");
            if !matches!(mime, "image/jpeg" | "image/png" | "image/webp" | "image/gif") {
                return None;
            }
            let u = info.get("url").and_then(Value::as_str)?;
            if !is_safe_public_media_url(u) {
                return None;
            }
            let title = p
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim_start_matches("File:")
                .chars()
                .take(80)
                .collect();
            Some(MediaSearchItem {
                url: u.to_string(),
                source: "Wikimedia",
                title,
            })
        })
        .take(MAX_RESULTS)
        .collect()
}

pub async fn search_gifs(http: &Client, query: &str) -> Result<Vec<MediaSearchItem>, String> {
    let q = query.trim();
    if q.is_empty() {
        return Err("Masukkan kata kunci GIF (contoh: `anime wave`, `cat vibing`).".to_string());
    }

    let slug = tenor_slug(q);
    let tenor_url = format!("https://tenor.com/search/{slug}-gifs");
    if let Ok(html) = fetch_html_limited(http, &tenor_url).await {
        let found = extract_tenor_gifs_from_html(&html);
        if !found.is_empty() {
            return Ok(found);
        }
    }

    let nekos = search_nekos_best(http, q, true).await;
    if !nekos.is_empty() {
        return Ok(nekos);
    }

    // Last resort: search GIFs via Bing Images
    let bing_q = format!("{q} gif");
    let bing_url = format!(
        "https://www.bing.com/images/search?q={}&adlt=strict&qft=+filterui:photo-animatedgif&form=HDRSC2",
        url_encode_component(&bing_q)
    );
    if let Ok(html) = fetch_html_limited(http, &bing_url).await {
        let items: Vec<MediaSearchItem> = extract_bing_image_urls(&html, false)
            .into_iter()
            .filter(|i| i.url.to_ascii_lowercase().contains(".gif"))
            .collect();
        if !items.is_empty() {
            return Ok(items);
        }
    }

    Err(format!("Tidak ditemukan GIF untuk `{q}`. Coba kata kunci lain!"))
}

pub async fn search_images(
    http: &Client,
    query: &str,
    prefer_pinterest: bool,
) -> Result<Vec<MediaSearchItem>, String> {
    let q = query.trim();
    if q.is_empty() {
        return Err("Masukkan kata kunci gambar (contoh: `anime aesthetic`, `cat`).".to_string());
    }

    let effective_q = if prefer_pinterest && !q.to_ascii_lowercase().contains("pinterest") {
        format!("{q} pinterest")
    } else {
        q.to_string()
    };

    let bing_url = format!(
        "https://www.bing.com/images/search?q={}&adlt=strict&form=HDRSC2",
        url_encode_component(&effective_q)
    );
    if let Ok(html) = fetch_html_limited(http, &bing_url).await {
        let found = extract_bing_image_urls(&html, prefer_pinterest);
        if !found.is_empty() {
            return Ok(found);
        }
    }

    let nekos = search_nekos_best(http, q, false).await;
    if !nekos.is_empty() {
        return Ok(nekos);
    }

    let wiki = search_wikimedia_images(http, q).await;
    if !wiki.is_empty() {
        return Ok(wiki);
    }

    Err(format!("Tidak ditemukan gambar untuk `{q}`. Coba kata kunci lain!"))
}

#[cfg(test)]
mod tests {
    use super::{extract_bing_image_urls, extract_tenor_gifs_from_html};

    #[test]
    fn extracts_and_deduplicates_tenor_gifs() {
        let html = r#"
            <img src="https://media1.tenor.com/m/1MfQk9vFF7MAAAAC/anime-bye-bye-maki.gif">
            <img src="https://media.tenor.com/1MfQk9vFF7MAAAAM/anime-bye-bye-maki.gif">
            <img src="https://media.tenor.com/H4xLf6epW-wAAAA1/anime-wave.webp">
            <img src="https://media.tenor.com/H4xLf6epW-wAAAAM/anime-wave.gif">
        "#;
        let items = extract_tenor_gifs_from_html(html);
        assert_eq!(items.len(), 2);
        assert_eq!(
            items[0].url,
            "https://media1.tenor.com/m/1MfQk9vFF7MAAAAC/anime-bye-bye-maki.gif"
        );
        assert_eq!(
            items[1].url,
            "https://media.tenor.com/H4xLf6epW-wAAAAM/anime-wave.gif"
        );
    }

    #[test]
    fn extracts_bing_and_prioritizes_pinterest_urls() {
        let html = r#"
            {"murl":"https://example.com/normal.jpg"}
            {"murl":"https://i.pinimg.com/736x/ab/cd/ef/sample.jpg"}
            {"murl":"http://insecure.com/bad.jpg"}
        "#;
        let all = extract_bing_image_urls(html, false);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].source, "Pinterest");

        let pin_only = extract_bing_image_urls(html, true);
        assert_eq!(pin_only.len(), 1);
        assert!(pin_only[0].url.contains("pinimg.com"));
    }
}
