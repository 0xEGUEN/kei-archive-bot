use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    sync::OnceLock,
    time::Duration,
};

use reqwest::{redirect::Policy, Client};
use serde_json::Value;
use tokio::time::timeout;

use crate::{discord::rest::DISCORD_API, state::AppState};

const MAX_AI_IMAGES: usize = 3;
const MAX_IMAGE_BYTES: usize = 4 * 1024 * 1024; // 4 MB per image
const MAX_AVATAR_BYTES: usize = 8 * 1024 * 1024; // 8 MB Discord avatar limit
const MAX_OG_HTML_BYTES: usize = 512 * 1024; // 512 KB cap for OpenGraph HTML

pub fn is_globally_routable_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_globally_routable_v4(v4),
        IpAddr::V6(v6) => is_globally_routable_v6(v6),
    }
}

fn is_globally_routable_v4(ip: Ipv4Addr) -> bool {
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_multicast()
        || (ip.octets()[0] == 100 && (ip.octets()[1] & 0xc0) == 64))
}

fn is_globally_routable_v6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_globally_routable_v4(v4);
    }
    let seg0 = ip.segments()[0];
    let is_ula = (seg0 & 0xfe00) == 0xfc00;
    let is_link_local = (seg0 & 0xffc0) == 0xfe80;
    !(ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() || is_ula || is_link_local)
}

/// Validates that a hostname/IP string is not obviously local, private, or link-local.
pub fn is_safe_public_host(raw_host: &str) -> bool {
    if raw_host.chars().any(|c| c.is_whitespace() || c.is_control())
        || raw_host.contains(['\\', '/', '?', '#', '@'])
    {
        return false;
    }
    let host = if raw_host.starts_with('[') {
        if let Some(inner) = raw_host.strip_prefix('[').and_then(|s| s.split(']').next()) {
            inner.trim().to_ascii_lowercase()
        } else {
            return false;
        }
    } else {
        raw_host
            .split(':')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase()
    };
    if host.is_empty()
        || host == "localhost"
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || host.ends_with(".internal")
        || host.ends_with(".lan")
    {
        return false;
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        return is_globally_routable_ip(ip);
    }
    host.contains('.')
}

/// Resolves DNS and verifies every returned IP is globally routable (anti-DNS-rebinding SSRF check).
pub async fn verify_public_host_dns(host: &str, port: u16) -> bool {
    if !is_safe_public_host(host) {
        return false;
    }
    let clean = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = clean.parse::<IpAddr>() {
        return is_globally_routable_ip(ip);
    }
    let Ok(Ok(addrs)) = timeout(
        Duration::from_secs(3),
        tokio::net::lookup_host((clean, port)),
    )
    .await
    else {
        return false;
    };
    let mut any = false;
    for addr in addrs {
        any = true;
        if !is_globally_routable_ip(addr.ip()) {
            return false;
        }
    }
    any
}

fn extract_https_host(url: &str) -> Option<&str> {
    let rest = url.strip_prefix("https://")?;
    let authority = rest.split(['/', '\\', '?', '#']).next().unwrap_or("");
    if authority.is_empty()
        || authority.contains('@')
        || authority.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return None;
    }
    Some(authority)
}

/// Blocks SSRF attempts against loopback, link-local, or private network hosts.
pub fn is_safe_public_media_url(url: &str) -> bool {
    let Some(authority) = extract_https_host(url) else {
        return false;
    };
    if authority.starts_with('[') {
        return false;
    }
    is_safe_public_host(authority)
}

/// Shared HTTP client with automatic redirects disabled so every hop can be DNS-verified against SSRF.
pub fn safe_external_http_client() -> &'static Client {
    static CLIENT: OnceLock<Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        Client::builder()
            .timeout(Duration::from_secs(12))
            .user_agent("kei-archive-bot/1.0")
            .redirect(Policy::none())
            .build()
            .expect("Failed to create safe media HTTP client")
    })
}

/// Performs an HTTPS GET request while validating DNS resolution on the initial URL and every redirect hop.
pub async fn safe_https_get(
    url: &str,
    hop_timeout: Duration,
    headers: &[(&str, &str)],
) -> Result<reqwest::Response, String> {
    let client = safe_external_http_client();
    let mut current = url.trim().to_string();

    for hop in 0..=4 {
        if !is_safe_public_media_url(&current) || !is_safe_resolved_https_url(&current).await {
            return Err("URL tidak aman atau mengarah ke jaringan lokal/privat.".to_string());
        }
        let mut req = client.get(&current);
        for &(k, v) in headers {
            req = req.header(k, v);
        }
        let resp = timeout(hop_timeout, req.send())
            .await
            .map_err(|_| "Timeout menghubungi server eksternal.".to_string())?
            .map_err(|e| format!("Gagal terhubung: {e}"))?;

        if resp.status().is_redirection() {
            if hop == 4 {
                return Err("Terlalu banyak redirect.".to_string());
            }
            let Some(loc) = resp.headers().get("location").and_then(|v| v.to_str().ok()) else {
                return Err("Redirect tanpa header Location.".to_string());
            };
            let next = resp
                .url()
                .join(loc)
                .map_err(|_| "URL redirect tidak valid.".to_string())?;
            current = next.to_string();
            continue;
        }
        return Ok(resp);
    }
    Err("Terlalu banyak redirect.".to_string())
}

#[derive(Clone, Debug)]
pub struct AiImageInput {
    pub data_url: String,
    pub label: String,
}

#[derive(Clone, Debug, Default)]
pub struct AiMediaPayload {
    pub images: Vec<AiImageInput>,
    pub notes: Vec<String>,
}

impl AiMediaPayload {
    pub fn is_empty(&self) -> bool {
        self.images.is_empty() && self.notes.is_empty()
    }

    pub fn summary_tag(&self) -> String {
        if self.notes.is_empty() && self.images.is_empty() {
            return String::new();
        }
        let mut parts = self.notes.clone();
        if parts.is_empty() && !self.images.is_empty() {
            let names: Vec<&str> = self.images.iter().map(|i| i.label.as_str()).collect();
            parts.push(format!("Gambar: {}", names.join(", ")));
        }
        format!("[Lampiran Discord: {}]", parts.join(" | "))
    }
}

struct ImageCandidate {
    url: String,
    mime_hint: Option<String>,
    label: String,
}

fn is_image_attachment(att: &Value) -> bool {
    if let Some(ct) = att.get("content_type").and_then(Value::as_str) {
        if ct.to_ascii_lowercase().starts_with("image/") {
            return true;
        }
    }
    if let Some(name) = att.get("filename").and_then(Value::as_str) {
        let lower = name.to_ascii_lowercase();
        if lower.ends_with(".png")
            || lower.ends_with(".jpg")
            || lower.ends_with(".jpeg")
            || lower.ends_with(".webp")
            || lower.ends_with(".gif")
        {
            return true;
        }
    }
    false
}

fn embed_preview_url(emb: &Value) -> Option<&str> {
    let emb_type = emb.get("type").and_then(Value::as_str).unwrap_or("");
    // For gifv embeds (Klipy/Tenor/Giphy), thumbnail.proxy_url is a static frame hosted on Discord CDN
    // which bypasses Cloudflare and works cleanly with all vision models.
    let candidates = if emb_type == "gifv" {
        [
            emb.pointer("/thumbnail/proxy_url"),
            emb.pointer("/image/proxy_url"),
            emb.pointer("/thumbnail/url"),
            emb.pointer("/image/url"),
        ]
    } else {
        [
            emb.pointer("/image/proxy_url"),
            emb.pointer("/thumbnail/proxy_url"),
            emb.pointer("/image/url"),
            emb.pointer("/thumbnail/url"),
        ]
    };
    for c in candidates {
        if let Some(u) = c.and_then(Value::as_str) {
            if u.starts_with("http://") || u.starts_with("https://") {
                return Some(u);
            }
        }
    }
    None
}

fn extract_urls(text: &str) -> Vec<String> {
    text.split_whitespace()
        .filter_map(|tok| {
            let clean = tok.trim_matches(|c| {
                matches!(c, '<' | '>' | '(' | ')' | '[' | ']' | '"' | '\'' | ',' | ';')
            });
            if clean.starts_with("https://") || clean.starts_with("http://") {
                Some(clean.to_string())
            } else {
                None
            }
        })
        .collect()
}

fn is_gif_provider_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.contains("klipy.com/")
        || lower.contains("tenor.com/")
        || lower.contains("giphy.com/")
        || lower.contains("gfycat.com/")
        || lower.contains("imgur.com/")
}

fn is_direct_image_url(url: &str) -> bool {
    let path_part = url
        .split('?')
        .next()
        .unwrap_or(url)
        .to_ascii_lowercase();
    path_part.ends_with(".png")
        || path_part.ends_with(".jpg")
        || path_part.ends_with(".jpeg")
        || path_part.ends_with(".webp")
        || path_part.ends_with(".gif")
        || path_part.contains("media.tenor.com/")
        || path_part.contains("media.giphy.com/")
        || path_part.contains("i.giphy.com/")
        || path_part.contains("i.imgur.com/")
        || path_part.contains("media.discordapp.net/attachments/")
        || path_part.contains("cdn.discordapp.com/attachments/")
        || path_part.contains("media.discordapp.net/stickers/")
        || path_part.contains("images-ext-")
}

fn msg_has_media_url(msg: &Value) -> bool {
    let content = msg.get("content").and_then(Value::as_str).unwrap_or("");
    extract_urls(content)
        .iter()
        .any(|u| is_gif_provider_url(u) || is_direct_image_url(u))
}

fn infer_mime(url: &str, hint: Option<&str>, bytes: &[u8]) -> &'static str {
    if bytes.len() >= 8 && &bytes[0..8] == b"\x89PNG\r\n\x1a\n" {
        return "image/png";
    }
    if bytes.len() >= 3 && &bytes[0..3] == b"\xff\xd8\xff" {
        return "image/jpeg";
    }
    if bytes.len() >= 6 && (&bytes[0..6] == b"GIF87a" || &bytes[0..6] == b"GIF89a") {
        return "image/gif";
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return "image/webp";
    }
    if let Some(h) = hint {
        let lower = h.to_ascii_lowercase();
        if lower.contains("png") {
            return "image/png";
        }
        if lower.contains("jpeg") || lower.contains("jpg") {
            return "image/jpeg";
        }
        if lower.contains("webp") {
            return "image/webp";
        }
        if lower.contains("gif") {
            return "image/gif";
        }
    }
    let u = url.to_ascii_lowercase();
    if u.contains(".jpg") || u.contains(".jpeg") {
        "image/jpeg"
    } else if u.contains(".webp") {
        "image/webp"
    } else if u.contains(".gif") {
        "image/gif"
    } else {
        "image/png"
    }
}

pub fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    let mut i = 0usize;
    while i < input.len() {
        let b0 = input[i];
        let b1 = if i + 1 < input.len() { input[i + 1] } else { 0 };
        let b2 = if i + 2 < input.len() { input[i + 2] } else { 0 };

        out.push(TABLE[(b0 >> 2) as usize] as char);
        out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        if i + 1 < input.len() {
            out.push(TABLE[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char);
        } else {
            out.push('=');
        }
        if i + 2 < input.len() {
            out.push(TABLE[(b2 & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        i += 3;
    }
    out
}

fn push_unique_candidate(candidates: &mut Vec<ImageCandidate>, cand: ImageCandidate) {
    if candidates.len() >= MAX_AI_IMAGES {
        return;
    }
    if candidates.iter().any(|c| c.url == cand.url) {
        return;
    }
    candidates.push(cand);
}

fn collect_from_msg_obj(
    msg: &Value,
    suffix: &str,
    candidates: &mut Vec<ImageCandidate>,
    notes: &mut Vec<String>,
) {
    if let Some(atts) = msg.get("attachments").and_then(Value::as_array) {
        for att in atts {
            if !is_image_attachment(att) {
                continue;
            }
            let filename = att
                .get("filename")
                .and_then(Value::as_str)
                .unwrap_or("image.png");
            let mime = att
                .get("content_type")
                .and_then(Value::as_str)
                .map(String::from);
            let url = att
                .get("proxy_url")
                .or_else(|| att.get("url"))
                .and_then(Value::as_str);
            let size = att.get("size").and_then(Value::as_u64).unwrap_or(0);
            notes.push(format!("Gambar \"{filename}\"{suffix}"));
            if size > MAX_IMAGE_BYTES as u64 {
                continue;
            }
            if let Some(u) = url {
                push_unique_candidate(
                    candidates,
                    ImageCandidate {
                        url: u.to_string(),
                        mime_hint: mime,
                        label: format!("{filename}{suffix}"),
                    },
                );
            }
        }
    }

    if let Some(stickers) = msg.get("sticker_items").and_then(Value::as_array) {
        for st in stickers {
            let name = st.get("name").and_then(Value::as_str).unwrap_or("stiker");
            let id = st.get("id").and_then(Value::as_str).unwrap_or("");
            let fmt = st.get("format_type").and_then(Value::as_u64).unwrap_or(1);

            match fmt {
                1 => {
                    notes.push(format!("Stiker Discord \"{name}\"{suffix}"));
                    if !id.is_empty() {
                        push_unique_candidate(
                            candidates,
                            ImageCandidate {
                                url: format!(
                                    "https://media.discordapp.net/stickers/{id}.png?size=256"
                                ),
                                mime_hint: Some("image/png".to_string()),
                                label: format!("stiker:{name}{suffix}"),
                            },
                        );
                    }
                }
                2 => {
                    notes.push(format!("Stiker animasi APNG \"{name}\"{suffix}"));
                    if !id.is_empty() {
                        push_unique_candidate(
                            candidates,
                            ImageCandidate {
                                url: format!(
                                    "https://media.discordapp.net/stickers/{id}.png?size=256&passthrough=false"
                                ),
                                mime_hint: Some("image/png".to_string()),
                                label: format!("stiker:{name}{suffix}"),
                            },
                        );
                    }
                }
                4 => {
                    notes.push(format!("Stiker GIF \"{name}\"{suffix}"));
                    if !id.is_empty() {
                        push_unique_candidate(
                            candidates,
                            ImageCandidate {
                                url: format!(
                                    "https://media.discordapp.net/stickers/{id}.gif?size=256"
                                ),
                                mime_hint: Some("image/gif".to_string()),
                                label: format!("stiker:{name}{suffix}"),
                            },
                        );
                    }
                }
                _ => {
                    // format_type 3 = Lottie JSON animation (not rasterized on CDN)
                    notes.push(format!(
                        "Stiker Lottie Discord \"{name}\" (hanya nama stiker, animasi vektor){suffix}"
                    ));
                }
            }
        }
    }

    let before_embed_count = candidates.len();
    if let Some(embeds) = msg.get("embeds").and_then(Value::as_array) {
        for emb in embeds {
            if candidates.len() >= MAX_AI_IMAGES {
                break;
            }
            if let Some(u) = embed_preview_url(emb) {
                let kind = if emb.get("type").and_then(Value::as_str) == Some("gifv") {
                    "GIF"
                } else {
                    "Embed gambar"
                };
                notes.push(format!("{kind}{suffix}"));
                push_unique_candidate(
                    candidates,
                    ImageCandidate {
                        url: u.to_string(),
                        mime_hint: None,
                        label: format!("embed-gif{suffix}"),
                    },
                );
            }
        }
    }

    // If no embed preview was captured yet, check direct image URLs inside message content
    if candidates.len() == before_embed_count {
        let content = msg.get("content").and_then(Value::as_str).unwrap_or("");
        for u in extract_urls(content) {
            if is_direct_image_url(&u) {
                notes.push(format!("Link gambar/GIF{suffix}"));
                push_unique_candidate(
                    candidates,
                    ImageCandidate {
                        url: u,
                        mime_hint: None,
                        label: format!("link-image{suffix}"),
                    },
                );
            }
        }
    }
}

fn msg_obj_has_media(msg: &Value) -> bool {
    let has_att = msg
        .get("attachments")
        .and_then(Value::as_array)
        .map(|a| a.iter().any(is_image_attachment))
        .unwrap_or(false);
    if has_att {
        return true;
    }
    let has_sticker = msg
        .get("sticker_items")
        .and_then(Value::as_array)
        .map(|a| !a.is_empty())
        .unwrap_or(false);
    if has_sticker {
        return true;
    }
    let has_embed_img = msg
        .get("embeds")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().any(|e| embed_preview_url(e).is_some()))
        .unwrap_or(false);
    if has_embed_img {
        return true;
    }
    msg_has_media_url(msg)
}

pub fn has_direct_discord_media(msg: &Value) -> bool {
    msg_obj_has_media(msg)
}

pub fn has_discord_media(msg: &Value) -> bool {
    if msg_obj_has_media(msg) {
        return true;
    }
    if let Some(ref_msg) = msg.get("referenced_message").filter(|v| v.is_object()) {
        if msg_obj_has_media(ref_msg) {
            return true;
        }
    }
    // If Discord sent a reply pointer without embedding referenced_message, check via REST later
    msg.pointer("/message_reference/message_id")
        .and_then(Value::as_str)
        .is_some()
        && msg.get("referenced_message").is_none_or(Value::is_null)
}

async fn fetch_discord_message(
    http: &Client,
    token: &str,
    channel_id: &str,
    message_id: &str,
) -> Option<Value> {
    let url = format!("{DISCORD_API}/channels/{channel_id}/messages/{message_id}");
    let resp = timeout(
        Duration::from_secs(5),
        http.get(&url)
            .header("Authorization", format!("Bot {token}"))
            .send(),
    )
    .await
    .ok()?
    .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    timeout(Duration::from_secs(5), resp.json::<Value>())
        .await
        .ok()?
        .ok()
}

fn extract_og_image_from_html(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    for marker in [
        "property=\"og:image\"",
        "property='og:image'",
        "name=\"twitter:image\"",
        "name='twitter:image'",
    ] {
        let Some(pos) = lower.find(marker) else {
            continue;
        };
        let tag_start = lower[..pos].rfind('<').unwrap_or(pos);
        let tag_end = lower[pos..].find('>').map(|e| pos + e + 1)?;
        let tag = &html[tag_start..tag_end];
        let tag_lower = &lower[tag_start..tag_end];
        let Some(cpos) = tag_lower.find("content=") else {
            continue;
        };
        let after = &tag[cpos + 8..];
        let quote = after.chars().next()?;
        if quote == '"' || quote == '\'' {
            let inner = &after[1..];
            if let Some(end_q) = inner.find(quote) {
                let u = inner[..end_q].replace("&amp;", "&");
                if u.starts_with("http://") || u.starts_with("https://") {
                    return Some(u);
                }
            }
        }
    }
    None
}

pub async fn is_safe_resolved_https_url(url: &str) -> bool {
    let Some(authority) = extract_https_host(url) else {
        return false;
    };
    if authority.starts_with('[') {
        return false;
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => (h, p.parse::<u16>().unwrap_or(443)),
        None => (authority, 443),
    };
    verify_public_host_dns(host, port).await
}

async fn resolve_og_image(_http: &Client, page_url: &str) -> Option<String> {
    let resp = safe_https_get(
        page_url,
        Duration::from_secs(5),
        &[("Accept", "text/html,application/xhtml+xml")],
    )
    .await
    .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    if resp.content_length().is_some_and(|l| l > MAX_OG_HTML_BYTES as u64) {
        return None;
    }
    let bytes = timeout(Duration::from_secs(5), resp.bytes()).await.ok()?.ok()?;
    if bytes.len() > MAX_OG_HTML_BYTES {
        return None;
    }
    let html = String::from_utf8_lossy(&bytes);
    extract_og_image_from_html(&html)
}

async fn download_candidates(_http: &Client, candidates: Vec<ImageCandidate>) -> Vec<AiImageInput> {
    let mut out = Vec::new();
    for cand in candidates.into_iter().take(MAX_AI_IMAGES) {
        let Ok(resp) = safe_https_get(&cand.url, Duration::from_secs(8), &[]).await else {
            continue;
        };
        if !resp.status().is_success() {
            continue;
        }
        if let Some(len) = resp.content_length() {
            if len > MAX_IMAGE_BYTES as u64 {
                continue;
            }
        }
        let resp_ct = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .map(String::from);
        if let Some(ref ct) = resp_ct {
            let ct_low = ct.to_ascii_lowercase();
            if ct_low.starts_with("text/") || ct_low.contains("html") || ct_low.contains("json") {
                continue;
            }
        }
        let Ok(Ok(bytes)) = timeout(Duration::from_secs(8), resp.bytes()).await else {
            continue;
        };
        if bytes.is_empty() || bytes.len() > MAX_IMAGE_BYTES {
            continue;
        }
        let mime = infer_mime(
            &cand.url,
            resp_ct.as_deref().or(cand.mime_hint.as_deref()),
            &bytes,
        );
        let b64 = encode_base64(&bytes);
        out.push(AiImageInput {
            data_url: format!("data:{mime};base64,{b64}"),
            label: cand.label,
        });
    }
    out
}

pub async fn fetch_avatar_data_uri(url: &str) -> Result<String, String> {
    let trimmed = url.trim();
    if !is_safe_public_media_url(trimmed) || !is_safe_resolved_https_url(trimmed).await {
        return Err(
            "❌ URL gambar harus HTTPS publik yang valid (tidak boleh mengarah ke IP lokal/privat)."
                .to_string(),
        );
    }

    let resp = safe_https_get(trimmed, Duration::from_secs(10), &[])
        .await
        .map_err(|e| format!("❌ Gagal mengunduh gambar avatar: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!(
            "❌ Gagal mengambil gambar (HTTP {}).",
            resp.status()
        ));
    }
    if let Some(len) = resp.content_length() {
        if len > MAX_AVATAR_BYTES as u64 {
            return Err("❌ Ukuran gambar melebihi batas maksimal Discord (8 MB).".to_string());
        }
    }

    let bytes = timeout(Duration::from_secs(10), resp.bytes())
        .await
        .map_err(|_| "⏱️ Timeout saat membaca data gambar.".to_string())?
        .map_err(|e| format!("❌ Gagal membaca bytes gambar: {e}"))?;

    if bytes.is_empty() {
        return Err("❌ File gambar kosong.".to_string());
    }
    if bytes.len() > MAX_AVATAR_BYTES {
        return Err("❌ Ukuran gambar melebihi batas maksimal Discord (8 MB).".to_string());
    }

    let mime = if bytes.len() >= 8 && &bytes[0..8] == b"\x89PNG\r\n\x1a\n" {
        "image/png"
    } else if bytes.len() >= 3 && &bytes[0..3] == b"\xff\xd8\xff" {
        "image/jpeg"
    } else if bytes.len() >= 6 && (&bytes[0..6] == b"GIF87a" || &bytes[0..6] == b"GIF89a") {
        "image/gif"
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Err(
            "❌ Format WebP belum didukung untuk foto profil bot Discord. Gunakan PNG, JPG, atau GIF."
                .to_string(),
        );
    } else {
        return Err(
            "❌ File bukan gambar yang valid. Gunakan gambar berformat PNG, JPG, atau GIF."
                .to_string(),
        );
    };

    let b64 = encode_base64(&bytes);
    Ok(format!("data:{mime};base64,{b64}"))
}

pub async fn extract_from_message(http: &Client, state: &AppState, msg: &Value) -> AiMediaPayload {
    let mut candidates = Vec::new();
    let mut notes = Vec::new();

    collect_from_msg_obj(msg, "", &mut candidates, &mut notes);

    // Discord sends MESSAGE_CREATE before Klipy/Tenor/Giphy embeds finish unfurling.
    // Wait briefly and re-fetch the message via REST so we get Discord's proxied GIF frame!
    if candidates.is_empty() && msg_has_media_url(msg) {
        if let (Some(ch_id), Some(mid)) = (
            msg.get("channel_id").and_then(Value::as_str),
            msg.get("id").and_then(Value::as_str),
        ) {
            for wait_ms in [650u64, 750u64] {
                tokio::time::sleep(Duration::from_millis(wait_ms)).await;
                if let Some(refreshed) =
                    fetch_discord_message(http, &state.config.token, ch_id, mid).await
                {
                    collect_from_msg_obj(&refreshed, "", &mut candidates, &mut notes);
                    if !candidates.is_empty() {
                        break;
                    }
                }
            }
        }
        // Fallback: try OpenGraph og:image (works for Tenor/Giphy/Imgur if Discord embed wasn't ready)
        if candidates.is_empty() {
            let content = msg.get("content").and_then(Value::as_str).unwrap_or("");
            for u in extract_urls(content) {
                if is_gif_provider_url(&u) {
                    if let Some(og) = resolve_og_image(http, &u).await {
                        notes.push("GIF (og:image)".to_string());
                        push_unique_candidate(
                            &mut candidates,
                            ImageCandidate {
                                url: og,
                                mime_hint: None,
                                label: "gif-og".to_string(),
                            },
                        );
                        break;
                    }
                }
            }
        }
    }

    // Replied message media (attachments, stickers, GIF embeds, or missing referenced_message)
    let fetched_ref: Option<Value> = if let Some(ref_msg) =
        msg.get("referenced_message").filter(|v| v.is_object())
    {
        let before = candidates.len();
        collect_from_msg_obj(
            ref_msg,
            " (dari pesan yang di-reply)",
            &mut candidates,
            &mut notes,
        );
        if candidates.len() == before && msg_has_media_url(ref_msg) {
            if let (Some(rch), Some(rmid)) = (
                ref_msg
                    .get("channel_id")
                    .or_else(|| msg.get("channel_id"))
                    .and_then(Value::as_str),
                ref_msg.get("id").and_then(Value::as_str),
            ) {
                fetch_discord_message(http, &state.config.token, rch, rmid).await
            } else {
                None
            }
        } else {
            None
        }
    } else if let (Some(rch), Some(rmid)) = (
        msg.pointer("/message_reference/channel_id")
            .or_else(|| msg.get("channel_id"))
            .and_then(Value::as_str),
        msg.pointer("/message_reference/message_id")
            .and_then(Value::as_str),
    ) {
        fetch_discord_message(http, &state.config.token, rch, rmid).await
    } else {
        None
    };

    if let Some(ref ref_full) = fetched_ref {
        collect_from_msg_obj(
            ref_full,
            " (dari pesan yang di-reply)",
            &mut candidates,
            &mut notes,
        );
        // If Gateway omitted referenced_message, preserve its text snippet too
        if msg.get("referenced_message").is_none_or(Value::is_null) {
            let ref_author = ref_full
                .pointer("/author/global_name")
                .or_else(|| ref_full.pointer("/author/username"))
                .and_then(Value::as_str)
                .unwrap_or("User");
            let ref_text = ref_full
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if !ref_text.is_empty() {
                let short: String = ref_text.chars().take(240).collect();
                notes.push(format!(
                    "Teks pesan yang di-reply ({ref_author}): \"{short}\""
                ));
            }
        }
        if candidates.is_empty() && msg_has_media_url(ref_full) {
            let rc = ref_full.get("content").and_then(Value::as_str).unwrap_or("");
            for u in extract_urls(rc) {
                if is_gif_provider_url(&u) {
                    if let Some(og) = resolve_og_image(http, &u).await {
                        notes.push("GIF (dari pesan yang di-reply)".to_string());
                        push_unique_candidate(
                            &mut candidates,
                            ImageCandidate {
                                url: og,
                                mime_hint: None,
                                label: "reply-gif".to_string(),
                            },
                        );
                        break;
                    }
                }
            }
        }
    }

    let images = download_candidates(http, candidates).await;
    AiMediaPayload { images, notes }
}

pub async fn extract_from_interaction(http: &Client, interaction: &Value) -> AiMediaPayload {
    let mut candidates = Vec::new();
    let mut notes = Vec::new();

    if let Some(resolved_atts) = interaction
        .pointer("/data/resolved/attachments")
        .and_then(Value::as_object)
    {
        for att in resolved_atts.values() {
            if !is_image_attachment(att) {
                continue;
            }
            let filename = att
                .get("filename")
                .and_then(Value::as_str)
                .unwrap_or("image.png");
            let mime = att
                .get("content_type")
                .and_then(Value::as_str)
                .map(String::from);
            let url = att
                .get("proxy_url")
                .or_else(|| att.get("url"))
                .and_then(Value::as_str);
            let size = att.get("size").and_then(Value::as_u64).unwrap_or(0);
            notes.push(format!("Gambar \"{filename}\""));
            if size > MAX_IMAGE_BYTES as u64 {
                continue;
            }
            if let Some(u) = url {
                push_unique_candidate(
                    &mut candidates,
                    ImageCandidate {
                        url: u.to_string(),
                        mime_hint: mime,
                        label: filename.to_string(),
                    },
                );
            }
        }
    }

    let images = download_candidates(http, candidates).await;
    AiMediaPayload { images, notes }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{
        encode_base64, extract_og_image_from_html, has_discord_media, is_safe_public_host,
        is_safe_public_media_url,
    };

    #[test]
    fn blocks_ssrf_and_non_https_urls() {
        assert!(is_safe_public_media_url("https://cdn.discordapp.com/attachments/1/2/a.png"));
        assert!(is_safe_public_media_url("https://images-ext-1.discordapp.net/external/x/y.png"));
        assert!(!is_safe_public_media_url("http://cdn.discordapp.com/a.png"));
        assert!(!is_safe_public_media_url("https://127.0.0.1:8080/api/status?.png"));
        assert!(!is_safe_public_media_url("https://localhost/a.png"));
        assert!(!is_safe_public_media_url("https://169.254.169.254/latest/meta-data/.png"));
        assert!(!is_safe_public_media_url("https://192.168.1.1/a.png"));
        assert!(!is_safe_public_media_url("https://[::1]/a.png"));
    }

    #[test]
    fn validates_public_hosts_for_custom_nodes() {
        assert!(is_safe_public_host("lava.example.com"));
        assert!(is_safe_public_host("1.1.1.1"));
        assert!(!is_safe_public_host("localhost"));
        assert!(!is_safe_public_host("127.0.0.1"));
        assert!(!is_safe_public_host("10.0.0.5"));
        assert!(!is_safe_public_host("192.168.1.10"));
        assert!(!is_safe_public_host("169.254.169.254"));
        assert!(!is_safe_public_host("[::1]"));
        assert!(!is_safe_public_host("[fe80::1]"));
        assert!(!is_safe_public_host("[::ffff:127.0.0.1]"));
        assert!(!is_safe_public_host("intranet.local"));
        assert!(!is_safe_public_media_url("https://127.0.0.1\\evil.com"));
        assert!(!is_safe_public_host("evil.com?x=1"));
    }

    #[test]
    fn base64_matches_rfc4648() {
        assert_eq!(encode_base64(b""), "");
        assert_eq!(encode_base64(b"f"), "Zg==");
        assert_eq!(encode_base64(b"fo"), "Zm8=");
        assert_eq!(encode_base64(b"foo"), "Zm9v");
        assert_eq!(encode_base64(b"foob"), "Zm9vYg==");
        assert_eq!(encode_base64(b"fooba"), "Zm9vYmE=");
        assert_eq!(encode_base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn detects_discord_images_stickers_and_gif_links() {
        assert!(!has_discord_media(&json!({ "content": "halo" })));
        assert!(has_discord_media(&json!({
            "sticker_items": [{ "id": "123", "name": "Bocchi", "format_type": 1 }]
        })));
        assert!(has_discord_media(&json!({
            "attachments": [{ "filename": "foto.png", "content_type": "image/png" }]
        })));
        assert!(has_discord_media(&json!({
            "content": "https://klipy.com/gifs/mao-zedong-smoking"
        })));
        assert!(has_discord_media(&json!({
            "content": "yg ku reply beb",
            "referenced_message": {
                "embeds": [{
                    "type": "gifv",
                    "thumbnail": { "proxy_url": "https://images-ext-1.discordapp.net/external/abc/https/media.klipy.com/x.png" }
                }]
            }
        })));
    }

    #[test]
    fn parses_og_image_meta_tag() {
        let html = r#"<html><head><meta property="og:image" content="https://media.tenor.com/test.gif?a=1&amp;b=2"></head></html>"#;
        assert_eq!(
            extract_og_image_from_html(html).as_deref(),
            Some("https://media.tenor.com/test.gif?a=1&b=2")
        );
    }
}
