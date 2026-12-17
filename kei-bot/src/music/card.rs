use std::{
    io::Cursor,
    sync::{Mutex, OnceLock},
    time::Duration,
};

use ab_glyph::{point, Font, FontRef, PxScale, ScaleFont};
use image::{
    imageops::{self, FilterType},
    DynamicImage, ImageFormat, Rgba, RgbaImage,
};
use tokio::time::timeout;

use crate::{
    admin_tools::format_filter_label,
    ai_media::{is_safe_public_media_url, is_safe_resolved_https_url, safe_external_http_client},
    discord::ui_embeds::clean_music_title,
    state::{format_mm_ss, AppState, Track},
};

const CARD_W: u32 = 880;
const CARD_H: u32 = 260;
const MAX_THUMB_BYTES: usize = 5 * 1024 * 1024;

static FONT_BOLD_BYTES: &[u8] = include_bytes!("assets/PlusJakartaSans-Bold.ttf");
static FONT_MEDIUM_BYTES: &[u8] = include_bytes!("assets/PlusJakartaSans-Medium.ttf");

struct CardFonts {
    bold: FontRef<'static>,
    medium: FontRef<'static>,
    fallback: Option<FontRef<'static>>,
}

fn load_system_fallback_font() -> Option<FontRef<'static>> {
    const CANDIDATES: &[&str] = &[
        "C:\\Windows\\Fonts\\YuGothM.ttc",
        "C:\\Windows\\Fonts\\meiryo.ttc",
        "C:\\Windows\\Fonts\\msgothic.ttc",
        "C:\\Windows\\Fonts\\seguisym.ttf",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    ];
    for path in CANDIDATES {
        if let Ok(bytes) = std::fs::read(path) {
            let leaked: &'static [u8] = Box::leak(bytes.into_boxed_slice());
            if let Ok(f) = FontRef::try_from_slice(leaked) {
                return Some(f);
            }
        }
    }
    None
}

fn fonts() -> &'static CardFonts {
    static FONTS: OnceLock<CardFonts> = OnceLock::new();
    FONTS.get_or_init(|| CardFonts {
        bold: FontRef::try_from_slice(FONT_BOLD_BYTES).expect("valid embedded bold font"),
        medium: FontRef::try_from_slice(FONT_MEDIUM_BYTES).expect("valid embedded medium font"),
        fallback: load_system_fallback_font(),
    })
}

async fn fetch_thumbnail_image(url: &str) -> Option<DynamicImage> {
    static THUMB_CACHE: OnceLock<Mutex<Option<(String, DynamicImage)>>> = OnceLock::new();
    let cache = THUMB_CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(g) = cache.lock() {
        if let Some((cached_url, img)) = g.as_ref() {
            if cached_url == url {
                return Some(img.clone());
            }
        }
    }
    if !is_safe_public_media_url(url) || !is_safe_resolved_https_url(url).await {
        return None;
    }
    let client = safe_external_http_client();
    let resp = timeout(Duration::from_secs(6), client.get(url).send())
        .await
        .ok()?
        .ok()?;
    if !resp.status().is_success() || !is_safe_public_media_url(resp.url().as_str()) {
        return None;
    }
    if resp.content_length().is_some_and(|l| l > MAX_THUMB_BYTES as u64) {
        return None;
    }
    let bytes = timeout(Duration::from_secs(6), resp.bytes())
        .await
        .ok()?
        .ok()?;
    if bytes.is_empty() || bytes.len() > MAX_THUMB_BYTES {
        return None;
    }
    let img = image::load_from_memory(&bytes).ok()?;
    if let Ok(mut g) = cache.lock() {
        *g = Some((url.to_string(), img.clone()));
    }
    Some(img)
}

fn detect_source_label_and_fallback_color(url: &str) -> (&'static str, [u8; 3]) {
    let low = url.to_ascii_lowercase();
    if low.contains("music.youtube.com") {
        ("YT MUSIC", [255, 56, 86])
    } else if low.contains("youtube.com") || low.contains("youtu.be") {
        ("YOUTUBE", [255, 62, 78])
    } else if low.contains("spotify.com") {
        ("SPOTIFY", [30, 215, 96])
    } else if low.contains("soundcloud.com") {
        ("SOUNDCLOUD", [255, 102, 34])
    } else if low.contains("deezer.com") {
        ("DEEZER", [168, 72, 255])
    } else {
        ("STREAM", [96, 132, 255])
    }
}

pub fn extract_dominant_accent(img: &RgbaImage, fallback: [u8; 3]) -> [u8; 3] {
    let mut best_score = 0.0f32;
    let mut best_rgb = fallback;
    let step_x = (img.width() / 24).max(1);
    let step_y = (img.height() / 24).max(1);

    for y in (0..img.height()).step_by(step_y as usize) {
        for x in (0..img.width()).step_by(step_x as usize) {
            let p = img.get_pixel(x, y);
            if p[3] < 128 {
                continue;
            }
            let r = p[0] as f32 / 255.0;
            let g = p[1] as f32 / 255.0;
            let b = p[2] as f32 / 255.0;
            let max = r.max(g).max(b);
            let min = r.min(g).min(b);
            let delta = max - min;
            let lum = (max + min) * 0.5;
            if max < 0.20 || lum < 0.14 || lum > 0.88 {
                continue;
            }
            let sat = if delta == 0.0 {
                0.0
            } else {
                delta / (1.0 - (2.0 * lum - 1.0).abs().max(0.01))
            };
            let score = sat * (0.6 + lum * 0.6);
            if score > best_score {
                best_score = score;
                best_rgb = [
                    (p[0] as f32 * 0.85 + 38.0).min(255.0) as u8,
                    (p[1] as f32 * 0.85 + 38.0).min(255.0) as u8,
                    (p[2] as f32 * 0.85 + 38.0).min(255.0) as u8,
                ];
            }
        }
    }
    if best_score < 0.25 {
        fallback
    } else {
        best_rgb
    }
}

#[inline]
fn blend_pixel(dst: &mut Rgba<u8>, src: [u8; 4]) {
    let a = src[3] as u32;
    if a == 0 {
        return;
    }
    if a >= 255 {
        *dst = Rgba(src);
        return;
    }
    let inv = 255 - a;
    dst[0] = ((src[0] as u32 * a + dst[0] as u32 * inv) / 255) as u8;
    dst[1] = ((src[1] as u32 * a + dst[1] as u32 * inv) / 255) as u8;
    dst[2] = ((src[2] as u32 * a + dst[2] as u32 * inv) / 255) as u8;
    dst[3] = (a + (dst[3] as u32 * inv) / 255).min(255) as u8;
}

fn rounded_rect_coverage(px: f32, py: f32, x0: f32, y0: f32, w: f32, h: f32, r: f32) -> f32 {
    let x1 = x0 + w;
    let y1 = y0 + h;
    if px < x0 - 1.0 || px > x1 + 1.0 || py < y0 - 1.0 || py > y1 + 1.0 {
        return 0.0;
    }
    let cx = if px < x0 + r {
        x0 + r - px
    } else if px > x1 - r {
        px - (x1 - r)
    } else {
        0.0
    };
    let cy = if py < y0 + r {
        y0 + r - py
    } else if py > y1 - r {
        py - (y1 - r)
    } else {
        0.0
    };
    if cx == 0.0 || cy == 0.0 {
        let dx = (x0 - px).max(px - x1).max(0.0);
        let dy = (y0 - py).max(py - y1).max(0.0);
        let d = dx.max(dy);
        (1.0 - d).clamp(0.0, 1.0)
    } else {
        let dist = (cx * cx + cy * cy).sqrt();
        (r + 0.5 - dist).clamp(0.0, 1.0)
    }
}

fn fill_rounded_rect(
    canvas: &mut RgbaImage,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    r: f32,
    color: [u8; 4],
) {
    let x0 = x.max(0);
    let y0 = y.max(0);
    let x1 = (x + w + 1).min(canvas.width() as i32);
    let y1 = (y + h + 1).min(canvas.height() as i32);
    for py in y0..y1 {
        for px in x0..x1 {
            let cov = rounded_rect_coverage(
                px as f32 + 0.5,
                py as f32 + 0.5,
                x as f32,
                y as f32,
                w as f32,
                h as f32,
                r,
            );
            if cov > 0.0 {
                let alpha = ((color[3] as f32) * cov).round() as u8;
                blend_pixel(
                    canvas.get_pixel_mut(px as u32, py as u32),
                    [color[0], color[1], color[2], alpha],
                );
            }
        }
    }
}

fn stroke_rounded_rect(
    canvas: &mut RgbaImage,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    r: f32,
    color: [u8; 4],
) {
    let x0 = (x - 1).max(0);
    let y0 = (y - 1).max(0);
    let x1 = (x + w + 2).min(canvas.width() as i32);
    let y1 = (y + h + 2).min(canvas.height() as i32);
    for py in y0..y1 {
        for px in x0..x1 {
            let outer = rounded_rect_coverage(
                px as f32 + 0.5,
                py as f32 + 0.5,
                x as f32,
                y as f32,
                w as f32,
                h as f32,
                r,
            );
            let inner = rounded_rect_coverage(
                px as f32 + 0.5,
                py as f32 + 0.5,
                x as f32 + 1.2,
                y as f32 + 1.2,
                w as f32 - 2.4,
                h as f32 - 2.4,
                (r - 1.2).max(1.0),
            );
            let ring = (outer - inner).clamp(0.0, 1.0);
            if ring > 0.0 {
                let alpha = ((color[3] as f32) * ring).round() as u8;
                blend_pixel(
                    canvas.get_pixel_mut(px as u32, py as u32),
                    [color[0], color[1], color[2], alpha],
                );
            }
        }
    }
}

fn cover_resize_crop(img: &DynamicImage, target_w: u32, target_h: u32) -> RgbaImage {
    let (iw, ih) = (img.width().max(1), img.height().max(1));
    let scale = (target_w as f32 / iw as f32).max(target_h as f32 / ih as f32);
    let nw = ((iw as f32 * scale).ceil() as u32).max(target_w);
    let nh = ((ih as f32 * scale).ceil() as u32).max(target_h);
    let resized = img.resize_exact(nw, nh, FilterType::Lanczos3);
    let ox = (nw - target_w) / 2;
    let oy = (nh - target_h) / 2;
    resized.crop_imm(ox, oy, target_w, target_h).to_rgba8()
}

fn measure_text_width(font: &FontRef<'static>, fallback: Option<&FontRef<'static>>, text: &str, px: f32) -> f32 {
    let scale = PxScale::from(px);
    let sf = font.as_scaled(scale);
    let mut w = 0.0f32;
    for ch in text.chars() {
        let gid = font.glyph_id(ch);
        if gid.0 != 0 || ch.is_whitespace() {
            w += sf.h_advance(gid);
        } else if let Some(fb) = fallback {
            let fgid = fb.glyph_id(ch);
            w += fb.as_scaled(scale).h_advance(fgid);
        }
    }
    w
}

fn truncate_to_width(
    font: &FontRef<'static>,
    fallback: Option<&FontRef<'static>>,
    text: &str,
    px: f32,
    max_w: f32,
) -> String {
    if measure_text_width(font, fallback, text, px) <= max_w {
        return text.to_string();
    }
    let mut out = String::new();
    for ch in text.chars() {
        let mut candidate = out.clone();
        candidate.push(ch);
        candidate.push_str("...");
        if measure_text_width(font, fallback, &candidate, px) > max_w {
            break;
        }
        out.push(ch);
    }
    let trimmed = out.trim_end();
    if trimmed.is_empty() {
        "...".to_string()
    } else {
        format!("{trimmed}...")
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_text(
    canvas: &mut RgbaImage,
    font: &FontRef<'static>,
    fallback: Option<&FontRef<'static>>,
    text: &str,
    x: f32,
    baseline_y: f32,
    px: f32,
    color: [u8; 4],
) {
    let scale = PxScale::from(px);
    let sf = font.as_scaled(scale);
    let mut cursor_x = x;
    let cw = canvas.width() as i32;
    let ch_img = canvas.height() as i32;

    for ch in text.chars() {
        let (use_font, gid) = {
            let g = font.glyph_id(ch);
            if g.0 != 0 || ch.is_whitespace() {
                (font, g)
            } else if let Some(fb) = fallback {
                (fb, fb.glyph_id(ch))
            } else {
                (font, g)
            }
        };
        let use_sf = if std::ptr::eq(use_font, font) {
            sf
        } else {
            use_font.as_scaled(scale)
        };
        let glyph = gid.with_scale_and_position(scale, point(cursor_x, baseline_y));
        if let Some(outlined) = use_font.outline_glyph(glyph) {
            let bounds = outlined.px_bounds();
            let bx = bounds.min.x.floor() as i32;
            let by = bounds.min.y.floor() as i32;
            outlined.draw(|dx, dy, cov| {
                let px_i = bx + dx as i32;
                let py_i = by + dy as i32;
                if px_i < 0 || py_i < 0 || px_i >= cw || py_i >= ch_img {
                    return;
                }
                let cov = cov.clamp(0.0, 1.0);
                if cov > 0.01 {
                    let a = ((color[3] as f32) * cov).round() as u8;
                    blend_pixel(
                        canvas.get_pixel_mut(px_i as u32, py_i as u32),
                        [color[0], color[1], color[2], a],
                    );
                }
            });
        }
        cursor_x += use_sf.h_advance(gid);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_pill(
    canvas: &mut RgbaImage,
    font: &FontRef<'static>,
    fallback: Option<&FontRef<'static>>,
    label: &str,
    x: i32,
    y: i32,
    h: i32,
    bg: [u8; 4],
    border: [u8; 4],
    text_color: [u8; 4],
    font_px: f32,
) -> i32 {
    let tw = measure_text_width(font, fallback, label, font_px);
    let pad_x = 12.0;
    let w = (tw + pad_x * 2.0).ceil() as i32;
    let r = (h as f32) * 0.5;
    fill_rounded_rect(canvas, x, y, w, h, r, bg);
    stroke_rounded_rect(canvas, x, y, w, h, r, border);
    let baseline = y as f32 + (h as f32) * 0.5 + font_px * 0.34;
    draw_text(
        canvas,
        font,
        fallback,
        label,
        x as f32 + pad_x,
        baseline,
        font_px,
        text_color,
    );
    x + w + 8
}

#[allow(clippy::too_many_arguments)]
pub fn render_music_card_png(
    track: &Track,
    cover_img: Option<&DynamicImage>,
    pos_ms: u64,
    paused: bool,
    volume: u16,
    filter: &str,
    autoplay: bool,
) -> Result<Vec<u8>, String> {
    let f = fonts();
    let fb = f.fallback.as_ref();

    let (source_label, fallback_accent) = detect_source_label_and_fallback_color(&track.webpage_url);
    let accent = if let Some(img) = cover_img {
        let thumb_small = img.resize_exact(48, 48, FilterType::Triangle).to_rgba8();
        extract_dominant_accent(&thumb_small, fallback_accent)
    } else {
        fallback_accent
    };
    let status_accent = if paused { [241, 196, 15] } else { accent };

    let mut canvas = RgbaImage::from_pixel(CARD_W, CARD_H, Rgba([13, 16, 24, 255]));

    if let Some(img) = cover_img {
        let cropped = cover_resize_crop(img, 220, 65);
        let blurred = imageops::blur(&cropped, 5.0);
        let bg = imageops::resize(&blurred, CARD_W, CARD_H, FilterType::Triangle);
        for y in 0..CARD_H {
            let t = y as f32 / CARD_H as f32;
            let shade = 0.24 + 0.10 * (1.0 - t);
            for x in 0..CARD_W {
                let bp = bg.get_pixel(x, y);
                let r = (bp[0] as f32 * shade) as u8;
                let g = (bp[1] as f32 * shade) as u8;
                let b = (bp[2] as f32 * shade) as u8;
                canvas.put_pixel(x, y, Rgba([r, g, b, 255]));
            }
        }
    } else {
        for y in 0..CARD_H {
            for x in 0..CARD_W {
                let gx = x as f32 / CARD_W as f32;
                let gy = y as f32 / CARD_H as f32;
                let r = (14.0 + accent[0] as f32 * 0.14 * (1.0 - gx)) as u8;
                let g = (17.0 + accent[1] as f32 * 0.12 * (1.0 - gy)) as u8;
                let b = (26.0 + accent[2] as f32 * 0.18) as u8;
                canvas.put_pixel(x, y, Rgba([r, g, b, 255]));
            }
        }
    }

    // Dynamic radial accent glow behind album cover
    for y in 0..CARD_H {
        for x in 0..380 {
            let dx = x as f32 - 130.0;
            let dy = y as f32 - 130.0;
            let dist = (dx * dx + dy * dy).sqrt();
            if dist < 210.0 {
                let falloff = (1.0 - dist / 210.0).powi(2);
                let a = (falloff * 96.0).round() as u8;
                blend_pixel(
                    canvas.get_pixel_mut(x, y),
                    [status_accent[0], status_accent[1], status_accent[2], a],
                );
            }
        }
    }

    // Frosted glass card container + subtle border
    fill_rounded_rect(&mut canvas, 14, 14, 852, 232, 22.0, [20, 24, 36, 138]);
    stroke_rounded_rect(&mut canvas, 14, 14, 852, 232, 22.0, [255, 255, 255, 38]);

    // Album cover (192x192 rounded)
    let cov_x = 34i32;
    let cov_y = 34i32;
    let cov_sz = 192u32;
    if let Some(img) = cover_img {
        let cover = cover_resize_crop(img, cov_sz, cov_sz);
        for py in 0..cov_sz {
            for px in 0..cov_sz {
                let cov = rounded_rect_coverage(
                    px as f32 + 0.5,
                    py as f32 + 0.5,
                    0.0,
                    0.0,
                    cov_sz as f32,
                    cov_sz as f32,
                    18.0,
                );
                if cov > 0.0 {
                    let p = cover.get_pixel(px, py);
                    let a = ((p[3] as f32) * cov).round() as u8;
                    blend_pixel(
                        canvas.get_pixel_mut(cov_x as u32 + px, cov_y as u32 + py),
                        [p[0], p[1], p[2], a],
                    );
                }
            }
        }
    } else {
        fill_rounded_rect(
            &mut canvas,
            cov_x,
            cov_y,
            cov_sz as i32,
            cov_sz as i32,
            18.0,
            [accent[0] / 3 + 20, accent[1] / 3 + 22, accent[2] / 3 + 32, 230],
        );
        draw_text(
            &mut canvas,
            &f.bold,
            fb,
            "KEI",
            cov_x as f32 + 54.0,
            cov_y as f32 + 114.0,
            46.0,
            [255, 255, 255, 210],
        );
    }
    stroke_rounded_rect(
        &mut canvas,
        cov_x,
        cov_y,
        cov_sz as i32,
        cov_sz as i32,
        18.0,
        [255, 255, 255, 52],
    );

    // Top badges row
    let mut bx = 250i32;
    let by = 34i32;
    let status_txt = if paused { "PAUSED" } else { "NOW PLAYING" };
    bx = draw_pill(
        &mut canvas,
        &f.bold,
        fb,
        status_txt,
        bx,
        by,
        24,
        [status_accent[0], status_accent[1], status_accent[2], 68],
        [status_accent[0], status_accent[1], status_accent[2], 175],
        [255, 255, 255, 245],
        11.5,
    );
    bx = draw_pill(
        &mut canvas,
        &f.bold,
        fb,
        source_label,
        bx,
        by,
        24,
        [255, 255, 255, 24],
        [255, 255, 255, 45],
        [235, 240, 250, 235],
        11.5,
    );
    bx = draw_pill(
        &mut canvas,
        &f.medium,
        fb,
        "OPUS • 48kHz",
        bx,
        by,
        24,
        [255, 255, 255, 18],
        [255, 255, 255, 38],
        [205, 214, 230, 225],
        11.5,
    );
    if filter != "off" {
        bx = draw_pill(
            &mut canvas,
            &f.bold,
            fb,
            &format_filter_label(filter).to_ascii_uppercase(),
            bx,
            by,
            24,
            [accent[0], accent[1], accent[2], 45],
            [accent[0], accent[1], accent[2], 130],
            [245, 248, 255, 240],
            11.0,
        );
    }
    if autoplay && bx < 755 {
        let _ = draw_pill(
            &mut canvas,
            &f.bold,
            fb,
            "AUTOPLAY",
            bx,
            by,
            24,
            [46, 204, 113, 45],
            [46, 204, 113, 140],
            [225, 255, 236, 240],
            11.0,
        );
    }

    // Track title (cleaned) + Artist
    let max_text_w = 592.0;
    let clean_title = clean_music_title(&track.title);
    let title_fit = truncate_to_width(&f.bold, fb, &clean_title, 29.0, max_text_w);
    draw_text(
        &mut canvas,
        &f.bold,
        fb,
        &title_fit,
        250.0,
        95.0,
        29.0,
        [255, 255, 255, 255],
    );

    let artist_fit = truncate_to_width(&f.medium, fb, &track.author, 18.0, max_text_w);
    draw_text(
        &mut canvas,
        &f.medium,
        fb,
        &artist_fit,
        250.0,
        125.0,
        18.0,
        [203, 213, 225, 235],
    );

    // Dynamic Waveform Visualizer Bar
    let wave_x = 250i32;
    let wave_y = 148i32;
    let wave_h = 34i32;
    let bars = 48usize;
    let bar_w = 7i32;
    let gap = 5i32;
    let pos_secs = pos_ms / 1000;
    let dur_opt = track.duration_secs.filter(|&d| d > 0);
    let ratio = match dur_opt {
        Some(dur) => (pos_secs.min(dur) as f32 / dur as f32).clamp(0.0, 1.0),
        None => 1.0,
    };
    let active_idx = ((ratio * (bars - 1) as f32).round() as usize).min(bars - 1);

    let mut seed: u64 = 0x517cc1b727220a95;
    for b in track.title.bytes() {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(b as u64);
    }

    for i in 0..bars {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let shape = ((i as f32 * 0.42).sin().abs() * 0.45) + (((seed % 100) as f32 / 100.0) * 0.55);
        let bh = (8.0 + shape * (wave_h as f32 - 10.0)).round() as i32;
        let bx_i = wave_x + (i as i32) * (bar_w + gap);
        let by_i = wave_y + (wave_h - bh) / 2;
        let color = if dur_opt.is_some() && i == active_idx {
            [255, 255, 255, 250]
        } else if i <= active_idx {
            [status_accent[0], status_accent[1], status_accent[2], 235]
        } else {
            [255, 255, 255, 58]
        };
        fill_rounded_rect(&mut canvas, bx_i, by_i, bar_w, bh, 3.5, color);
    }

    // Bottom timestamps + requester & volume pills
    let time_str = match dur_opt {
        Some(dur) => format!("{}  /  {}", format_mm_ss(pos_secs.min(dur)), format_mm_ss(dur)),
        None => format!("{}  •  LIVE", format_mm_ss(pos_secs)),
    };
    draw_text(
        &mut canvas,
        &f.bold,
        fb,
        &time_str,
        250.0,
        214.0,
        15.0,
        [238, 242, 250, 240],
    );

    let req_label = truncate_to_width(
        &f.medium,
        fb,
        &format!("REQ @{}", track.requested_by),
        12.5,
        220.0,
    );
    let vol_label = format!("VOL {volume}%");
    let req_w = measure_text_width(&f.medium, fb, &req_label, 12.5) + 24.0;
    let vol_w = measure_text_width(&f.medium, fb, &vol_label, 12.5) + 24.0;
    let right_edge = 842.0;
    let req_x = (right_edge - req_w).round() as i32;
    let vol_x = (right_edge - req_w - 8.0 - vol_w).round() as i32;

    draw_pill(
        &mut canvas,
        &f.medium,
        fb,
        &vol_label,
        vol_x,
        196,
        24,
        [255, 255, 255, 20],
        [255, 255, 255, 42],
        [215, 224, 238, 235],
        12.5,
    );
    draw_pill(
        &mut canvas,
        &f.medium,
        fb,
        &req_label,
        req_x,
        196,
        24,
        [255, 255, 255, 20],
        [255, 255, 255, 42],
        [215, 224, 238, 235],
        12.5,
    );

    let mut out = Vec::new();
    DynamicImage::ImageRgba8(canvas)
        .write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
        .map_err(|e| format!("PNG encode error: {e}"))?;
    Ok(out)
}

pub async fn build_or_get_music_card_png(state: &AppState) -> Option<Vec<u8>> {
    let track = state.current_track()?;
    let paused = state.is_music_paused();
    let volume = state.volume_percent();
    let filter = state.audio_filter();
    let autoplay = state.is_autoplay();
    let pos_ms = state.current_position_ms();
    let pos_bucket = pos_ms / 5000;

    let key = format!(
        "{}|{}|{paused}|{volume}|{filter}|{autoplay}|{pos_bucket}",
        track.webpage_url, track.title
    );

    if let Ok(guard) = state.music_card_cache.read() {
        if let Some(cached) = guard.as_ref() {
            if cached.cache_key == key {
                return Some(cached.png_bytes.clone());
            }
        }
    }

    let cover_img = match track.thumbnail.as_deref() {
        Some(url) => fetch_thumbnail_image(url).await,
        None => None,
    };

    let track_c = track.clone();
    let filter_c = filter.clone();
    let png_bytes = tokio::task::spawn_blocking(move || {
        render_music_card_png(
            &track_c,
            cover_img.as_ref(),
            pos_ms,
            paused,
            volume,
            &filter_c,
            autoplay,
        )
    })
    .await
    .ok()?
    .ok()?;

    if let Ok(mut guard) = state.music_card_cache.write() {
        *guard = Some(crate::state::CachedMusicCard {
            cache_key: key,
            png_bytes: png_bytes.clone(),
        });
    }
    Some(png_bytes)
}

#[cfg(test)]
mod tests {
    use super::{extract_dominant_accent, render_music_card_png};
    use crate::state::Track;
    use image::{Rgba, RgbaImage};

    #[test]
    fn extracts_vibrant_accent_color() {
        let mut img = RgbaImage::from_pixel(16, 16, Rgba([10, 10, 10, 255]));
        img.put_pixel(4, 4, Rgba([220, 40, 80, 255]));
        let accent = extract_dominant_accent(&img, [96, 132, 255]);
        assert!(accent[0] > accent[1] && accent[0] > 180);
    }

    #[test]
    fn renders_fallback_png_card_cleanly() {
        let track = Track {
            title: "Stromae - papaoutai (Official Video)".to_string(),
            author: "Stromae".to_string(),
            thumbnail: None,
            webpage_url: "https://www.youtube.com/watch?v=oiKj0Z_Xnjc".to_string(),
            encoded: None,
            lazy_query: None,
            duration_secs: Some(233),
            requested_by: "Adwa".to_string(),
            requested_by_id: Some(12345),
        };
        let png = render_music_card_png(&track, None, 45_000, false, 100, "bassboost", true)
            .expect("card should render");
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!(png.len() > 2000);
    }
}
