use std::{io::Cursor, sync::Arc, time::Duration};

use image::{imageops::FilterType, DynamicImage, ImageFormat};
use reqwest::Client;
use serde_json::{json, Value};
use tokio::time::timeout;

use crate::{
    ai::send_chat_completion_req,
    ai_media::{encode_base64, safe_https_get},
    state::AppState,
};

const MAX_SCAN_IMAGE_BYTES: usize = 5 * 1024 * 1024;
const VISION_THUMB_MAX_DIM: u32 = 640;
pub const VISION_MIN_CONFIDENCE: u8 = 85;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VisionVerdict {
    pub is_phishing: bool,
    pub confidence: u8,
    pub category: String,
    pub reason: String,
}

pub async fn download_image_decoded(url: &str) -> Option<DynamicImage> {
    let resp = safe_https_get(url, Duration::from_secs(5), &[]).await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    if resp
        .content_length()
        .is_some_and(|l| l > MAX_SCAN_IMAGE_BYTES as u64)
    {
        return None;
    }
    let bytes = timeout(Duration::from_secs(5), resp.bytes())
        .await
        .ok()?
        .ok()?;
    if bytes.is_empty() || bytes.len() > MAX_SCAN_IMAGE_BYTES {
        return None;
    }
    tokio::task::spawn_blocking(move || image::load_from_memory(&bytes).ok())
        .await
        .ok()?
}

fn encode_thumbnail_data_url(img: &DynamicImage) -> Option<String> {
    let resized = if img.width() > VISION_THUMB_MAX_DIM || img.height() > VISION_THUMB_MAX_DIM {
        img.resize(VISION_THUMB_MAX_DIM, VISION_THUMB_MAX_DIM, FilterType::Triangle)
    } else {
        img.clone()
    };
    let rgb = DynamicImage::ImageRgb8(resized.to_rgb8());
    let mut buf = Vec::with_capacity(24 * 1024);
    rgb.write_to(&mut Cursor::new(&mut buf), ImageFormat::Jpeg)
        .ok()?;
    Some(format!("data:image/jpeg;base64,{}", encode_base64(&buf)))
}

pub fn parse_vision_verdict(raw: &str) -> Option<VisionVerdict> {
    let start = raw.find('{')?;
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    let mut end = None;
    for (offset, ch) in raw[start..].char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_string {
            match ch {
                '\\' => escaped = true,
                '"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '{' => depth += 1,
            '}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    end = Some(start + offset);
                    break;
                }
            }
            _ => {}
        }
    }
    let end = end?;
    let slice = &raw[start..=end];
    let val: Value = serde_json::from_str(slice).ok()?;
    let is_phishing = val.get("is_phishing").and_then(Value::as_bool)?;
    let confidence = val
        .get("confidence")
        .and_then(|v| {
            v.as_u64()
                .or_else(|| v.as_f64().map(|f| f.round().max(0.0) as u64))
        })
        .unwrap_or(0)
        .min(100) as u8;
    let category = val
        .get("category")
        .and_then(Value::as_str)
        .unwrap_or(if is_phishing { "Image Scam" } else { "Safe" })
        .trim()
        .chars()
        .take(48)
        .collect::<String>();
    let reason = val
        .get("reason")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .chars()
        .take(180)
        .collect::<String>();

    Some(VisionVerdict {
        is_phishing,
        confidence,
        category,
        reason,
    })
}

pub async fn classify_images_with_vision(
    http: &Client,
    state: &Arc<AppState>,
    images: &[DynamicImage],
    msg_text: &str,
    total_attachments: usize,
) -> Option<VisionVerdict> {
    let api_key = state.config.ai.api_key.clone()?;
    if images.is_empty() {
        return None;
    }

    let sample_imgs: Vec<DynamicImage> = images.iter().take(2).cloned().collect();
    let data_urls = tokio::task::spawn_blocking(move || {
        sample_imgs
            .iter()
            .filter_map(encode_thumbnail_data_url)
            .collect::<Vec<_>>()
    })
    .await
    .ok()?;

    if data_urls.is_empty() {
        return None;
    }

    let system_prompt = concat!(
        "You are a Discord anti-phishing security image classifier. ",
        "Identify compromised-account image scam spam, specifically:\n",
        "1. Fake celebrity crypto/casino giveaways (e.g., MrBeast, Elon Musk, Drake, Messi fake X/Twitter posts promising $1000-$10000 bonus, promo codes, 'Activate Code for Bonus', 'Withdrawal Success', fake crypto wallet screenshots, shady casino/betting domains).\n",
        "2. Fake Steam $50/$100 gift cards, fake Discord Nitro giveaway cards, or malicious QR login phishing screenshots.\n",
        "IMPORTANT: Do NOT flag normal memes, anime/fanart, gaming screenshots, selfies, real chat screenshots, music covers, or normal photos. ",
        "Only mark is_phishing=true when the image clearly shows a scam/phishing promotion.\n",
        "Respond ONLY with strict JSON (no markdown): ",
        "{\"is_phishing\": boolean, \"confidence\": 0-100, \"category\": \"short label\", \"reason\": \"short Indonesian reason\"}"
    );

    let text_snippet: String = msg_text.trim().chars().take(160).collect();
    let user_desc = format!(
        "Periksa {} gambar ini (total attachment di pesan: {total_attachments}). Teks pesan: \"{}\". Apakah ini gambar phishing/scam Discord?",
        data_urls.len(),
        if text_snippet.is_empty() { "(kosong)" } else { &text_snippet }
    );

    let mut content_parts = vec![json!({
        "type": "text",
        "text": user_desc
    })];
    for url in data_urls {
        content_parts.push(json!({
            "type": "image_url",
            "image_url": { "url": url }
        }));
    }

    let model = state.ai_model();
    let body = json!({
        "model": model,
        "messages": [
            { "role": "system", "content": system_prompt },
            { "role": "user", "content": content_parts }
        ],
        "max_tokens": 180,
        "temperature": 0.0
    });

    let resp = match send_chat_completion_req(http, state, &api_key, &body).await {
        Ok(r) => r,
        Err(err) => {
            state.log(format!("[AntiPhish] Vision request skipped: {err}"));
            return None;
        }
    };

    if !resp.status().is_success() {
        let status = resp.status();
        state.log(format!(
            "[AntiPhish] Vision model '{model}' returned HTTP {status} (pastikan model aktif mendukung vision)."
        ));
        return None;
    }

    let val = timeout(Duration::from_secs(10), resp.json::<Value>())
        .await
        .ok()?
        .ok()?;

    // Track token usage in shared AI meter
    let p_tok = val
        .pointer("/usage/prompt_tokens")
        .or_else(|| val.pointer("/usage/input_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let c_tok = val
        .pointer("/usage/completion_tokens")
        .or_else(|| val.pointer("/usage/output_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let t_tok = val
        .pointer("/usage/total_tokens")
        .and_then(Value::as_u64)
        .unwrap_or_else(|| p_tok.saturating_add(c_tok));
    if t_tok > 0 {
        state.record_ai_usage(p_tok, c_tok, t_tok, false, &model, None, None, None, None, None);
    }

    let raw_content = val.pointer("/choices/0/message/content").and_then(|v| {
        if let Some(s) = v.as_str() {
            Some(s.to_string())
        } else if let Some(arr) = v.as_array() {
            Some(
                arr.iter()
                    .filter_map(|p| p.get("text").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join(""),
            )
        } else {
            None
        }
    })?;

    parse_vision_verdict(&raw_content)
}

#[cfg(test)]
mod tests {
    use super::parse_vision_verdict;

    #[test]
    fn parses_plain_and_fenced_json_verdicts() {
        let plain = r#"{"is_phishing": true, "confidence": 96, "category": "MrBeast Crypto Scam", "reason": "Tweet MrBeast palsu promo kasino kripto dan withdrawal $3700"}"#;
        let v1 = parse_vision_verdict(plain).expect("plain json should parse");
        assert!(v1.is_phishing);
        assert_eq!(v1.confidence, 96);
        assert_eq!(v1.category, "MrBeast Crypto Scam");

        let fenced = "```json\n{\"is_phishing\": false, \"confidence\": 12, \"category\": \"Meme\", \"reason\": \"Meme biasa\"}\n```";
        let v2 = parse_vision_verdict(fenced).expect("fenced json should parse");
        assert!(!v2.is_phishing);
        assert_eq!(v2.confidence, 12);

        let trailing = "{\"is_phishing\": true, \"confidence\": 91, \"category\": \"Scam\", \"reason\": \"Fake {promo}\"} note: {extra}";
        let v3 = parse_vision_verdict(trailing).expect("json with trailing braces should parse");
        assert!(v3.is_phishing);
        assert_eq!(v3.confidence, 91);
        assert_eq!(v3.reason, "Fake {promo}");
    }
}
