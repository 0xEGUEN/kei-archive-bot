use std::time::Duration;

use reqwest::Client;
use serde_json::Value;
use tokio::time::timeout;

const MAX_AI_IMAGES: usize = 3;
const MAX_IMAGE_BYTES: usize = 4 * 1024 * 1024; // 4 MB per image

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
                if candidates.len() < MAX_AI_IMAGES {
                    candidates.push(ImageCandidate {
                        url: u.to_string(),
                        mime_hint: mime,
                        label: format!("{filename}{suffix}"),
                    });
                }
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
                    if !id.is_empty() && candidates.len() < MAX_AI_IMAGES {
                        candidates.push(ImageCandidate {
                            url: format!("https://media.discordapp.net/stickers/{id}.png?size=256"),
                            mime_hint: Some("image/png".to_string()),
                            label: format!("stiker:{name}{suffix}"),
                        });
                    }
                }
                2 => {
                    notes.push(format!("Stiker animasi APNG \"{name}\"{suffix}"));
                    if !id.is_empty() && candidates.len() < MAX_AI_IMAGES {
                        candidates.push(ImageCandidate {
                            url: format!(
                                "https://media.discordapp.net/stickers/{id}.png?size=256&passthrough=false"
                            ),
                            mime_hint: Some("image/png".to_string()),
                            label: format!("stiker:{name}{suffix}"),
                        });
                    }
                }
                4 => {
                    notes.push(format!("Stiker GIF \"{name}\"{suffix}"));
                    if !id.is_empty() && candidates.len() < MAX_AI_IMAGES {
                        candidates.push(ImageCandidate {
                            url: format!("https://media.discordapp.net/stickers/{id}.gif?size=256"),
                            mime_hint: Some("image/gif".to_string()),
                            label: format!("stiker:{name}{suffix}"),
                        });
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

    if candidates.len() < MAX_AI_IMAGES {
        if let Some(embeds) = msg.get("embeds").and_then(Value::as_array) {
            for emb in embeds {
                if candidates.len() >= MAX_AI_IMAGES {
                    break;
                }
                let url = emb
                    .pointer("/image/proxy_url")
                    .or_else(|| emb.pointer("/image/url"))
                    .or_else(|| emb.pointer("/thumbnail/proxy_url"))
                    .and_then(Value::as_str);
                if let Some(u) = url {
                    if u.starts_with("http://") || u.starts_with("https://") {
                        notes.push(format!("Embed gambar/GIF{suffix}"));
                        candidates.push(ImageCandidate {
                            url: u.to_string(),
                            mime_hint: None,
                            label: format!("embed-image{suffix}"),
                        });
                    }
                }
            }
        }
    }
}

pub fn has_discord_media(msg: &Value) -> bool {
    let has_direct_att = msg
        .get("attachments")
        .and_then(Value::as_array)
        .map(|a| a.iter().any(is_image_attachment))
        .unwrap_or(false);
    let has_direct_sticker = msg
        .get("sticker_items")
        .and_then(Value::as_array)
        .map(|a| !a.is_empty())
        .unwrap_or(false);
    if has_direct_att || has_direct_sticker {
        return true;
    }

    if let Some(ref_msg) = msg.get("referenced_message").filter(|v| v.is_object()) {
        let ref_att = ref_msg
            .get("attachments")
            .and_then(Value::as_array)
            .map(|a| a.iter().any(is_image_attachment))
            .unwrap_or(false);
        let ref_st = ref_msg
            .get("sticker_items")
            .and_then(Value::as_array)
            .map(|a| !a.is_empty())
            .unwrap_or(false);
        if ref_att || ref_st {
            return true;
        }
    }

    false
}

async fn download_candidates(http: &Client, candidates: Vec<ImageCandidate>) -> Vec<AiImageInput> {
    let mut out = Vec::new();
    for cand in candidates.into_iter().take(MAX_AI_IMAGES) {
        let Ok(Ok(resp)) = timeout(Duration::from_secs(8), http.get(&cand.url).send()).await else {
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

pub async fn extract_from_message(http: &Client, msg: &Value) -> AiMediaPayload {
    let mut candidates = Vec::new();
    let mut notes = Vec::new();

    collect_from_msg_obj(msg, "", &mut candidates, &mut notes);

    if let Some(ref_msg) = msg.get("referenced_message").filter(|v| v.is_object()) {
        collect_from_msg_obj(ref_msg, " (dari pesan yang di-reply)", &mut candidates, &mut notes);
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
                if candidates.len() < MAX_AI_IMAGES {
                    candidates.push(ImageCandidate {
                        url: u.to_string(),
                        mime_hint: mime,
                        label: filename.to_string(),
                    });
                }
            }
        }
    }

    let images = download_candidates(http, candidates).await;
    AiMediaPayload { images, notes }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{encode_base64, has_discord_media};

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
    fn detects_discord_images_and_stickers() {
        assert!(!has_discord_media(&json!({ "content": "halo" })));
        assert!(has_discord_media(&json!({
            "sticker_items": [{ "id": "123", "name": "Bocchi", "format_type": 1 }]
        })));
        assert!(has_discord_media(&json!({
            "attachments": [{ "filename": "foto.png", "content_type": "image/png" }]
        })));
        assert!(has_discord_media(&json!({
            "content": "ini apaan?",
            "referenced_message": {
                "attachments": [{ "filename": "meme.webp" }]
            }
        })));
    }
}
