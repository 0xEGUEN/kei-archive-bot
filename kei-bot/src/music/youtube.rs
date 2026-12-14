use std::{
    env,
    fs::{self, File},
    io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::OnceLock,
    time::Duration,
};

use flate2::read::DeflateDecoder;
use futures_util::StreamExt;
use reqwest::Client;
use serde_json::Value;
use tokio::{process::Command, sync::Mutex, time::timeout};

use crate::state::{AppState, Track};

const YTDLP_LOCAL_PATH: &str = ".bin/yt-dlp";
const YTDLP_TMP_PATH: &str = ".bin/yt-dlp.tmp";
const DENO_LOCAL_PATH: &str = ".bin/deno";
const DENO_ZIP_PATH: &str = ".bin/deno.zip";
const DENO_CACHE_DIR: &str = ".bin/deno-cache";
const QJS_LOCAL_PATH: &str = ".bin/qjs";
const QJS_TMP_PATH: &str = ".bin/qjs.tmp";
const YTDLP_CACHE_DIR: &str = ".bin/ytdlp-cache";

const YT_FORMAT_SELECTOR: &str =
    "251/250/249/140/139/ba[acodec=opus][protocol^=http]/ba[ext=webm][protocol^=http]/ba[ext=m4a][protocol^=http]/ba[protocol^=http]/18/ba/b";
const SC_FORMAT_SELECTOR: &str =
    "http_mp3_1_0/ba[protocol^=http]/ba[ext=mp3]/ba[ext=ogg]/ba[ext=opus]/ba[ext=m4a]/ba/b";

static YTDLP_OP_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

fn ytdlp_op_lock() -> &'static Mutex<()> {
    YTDLP_OP_LOCK.get_or_init(|| Mutex::new(()))
}

pub fn cleanup_local_ytdlp(state: &AppState) {
    let mut removed = false;
    for path in [
        YTDLP_LOCAL_PATH,
        YTDLP_TMP_PATH,
        DENO_LOCAL_PATH,
        DENO_ZIP_PATH,
        QJS_LOCAL_PATH,
        QJS_TMP_PATH,
    ] {
        if Path::new(path).is_file() && fs::remove_file(path).is_ok() {
            removed = true;
        }
    }
    for dir in [YTDLP_CACHE_DIR, DENO_CACHE_DIR] {
        if Path::new(dir).is_dir() && fs::remove_dir_all(dir).is_ok() {
            removed = true;
        }
    }
    if removed {
        state.log("[Music] Deleted temporary yt-dlp/js-runtime/cache files to free storage.");
    }
}

fn find_cookies_file(state: &AppState) -> Option<String> {
    if let Some(configured) = state.config.ytdlp_cookies.as_deref() {
        if Path::new(configured).is_file() {
            return Some(configured.to_string());
        }
    }
    for candidate in [
        "cookies.txt",
        ".bin/cookies.txt",
        "youtube_cookies.txt",
        "www.youtube.com_cookies.txt",
    ] {
        if Path::new(candidate).is_file() {
            return Some(candidate.to_string());
        }
    }
    None
}

fn inspect_cookies_file(path: &str, state: &AppState) {
    if let Ok(content) = fs::read_to_string(path) {
        let cookie_lines = content
            .lines()
            .filter(|l| {
                let t = l.trim();
                !t.is_empty() && !t.starts_with('#')
            })
            .count();
        let has_auth = content.contains("SAPISID")
            || content.contains("__Secure-3PSID")
            || content.contains("LOGIN_INFO");
        if cookie_lines == 0 {
            state.log_err(format!(
                "[Music] Warning: cookies file '{path}' looks empty!"
            ));
        } else if !has_auth {
            state.log_err(format!(
                "[Music] Warning: cookies file '{path}' ({cookie_lines} entries) lacks YouTube login cookies."
            ));
        } else {
            state.log(format!(
                "[Music] Using cookies file '{path}' ({cookie_lines} entries)."
            ));
        }
    }
}

fn is_direct_audio_url(query: &str) -> Option<&'static str> {
    let lower = query.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return None;
    }
    let path_part = lower.split('?').next().unwrap_or(&lower);
    if path_part.ends_with(".ogg") || path_part.ends_with(".opus") {
        Some("ogg")
    } else if path_part.ends_with(".webm") || path_part.ends_with(".mkv") {
        Some("webm")
    } else if path_part.ends_with(".mp3") {
        Some("mp3")
    } else if path_part.ends_with(".m4a") || path_part.ends_with(".mp4") {
        Some("mp4")
    } else if path_part.ends_with(".aac") {
        Some("aac")
    } else if path_part.ends_with(".m3u8") {
        Some("m3u8")
    } else {
        None
    }
}

fn is_soundcloud_url(query: &str) -> bool {
    let lower = query.to_ascii_lowercase();
    lower.contains("soundcloud.com/") || lower.contains("on.soundcloud.com/")
}

fn is_youtube_url(query: &str) -> bool {
    let lower = query.to_ascii_lowercase();
    lower.contains("youtube.com/") || lower.contains("youtu.be/")
}

fn is_musl_linux() -> bool {
    if Path::new("/etc/alpine-release").exists() {
        return true;
    }
    if let Ok(entries) = fs::read_dir("/lib") {
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().starts_with("ld-musl") {
                return true;
            }
        }
    }
    false
}

fn ytdlp_release_asset() -> Option<&'static str> {
    if env::consts::OS != "linux" {
        return None;
    }
    let musl = is_musl_linux();
    match (env::consts::ARCH, musl) {
        ("x86_64", false) => Some("yt-dlp_linux"),
        ("x86_64", true) => Some("yt-dlp_musllinux"),
        ("aarch64", false) => Some("yt-dlp_linux_aarch64"),
        ("aarch64", true) => Some("yt-dlp_musllinux_aarch64"),
        _ => None,
    }
}

fn deno_release_asset() -> Option<&'static str> {
    if env::consts::OS != "linux" || is_musl_linux() {
        return None;
    }
    match env::consts::ARCH {
        "x86_64" => Some("deno-x86_64-unknown-linux-gnu.zip"),
        "aarch64" => Some("deno-aarch64-unknown-linux-gnu.zip"),
        _ => None,
    }
}

fn qjs_release_asset() -> Option<&'static str> {
    if env::consts::OS != "linux" {
        return None;
    }
    match env::consts::ARCH {
        "x86_64" => Some("qjs-linux-x86_64"),
        "aarch64" => Some("qjs-linux-aarch64"),
        _ => None,
    }
}

#[cfg(unix)]
fn make_executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(meta) = fs::metadata(path) {
        let mut perms = meta.permissions();
        perms.set_mode(0o755);
        let _ = fs::set_permissions(path, perms);
    }
}

#[cfg(not(unix))]
fn make_executable(_path: &Path) {}

async fn download_to_file(
    http: &Client,
    url: &str,
    dest: &Path,
    timeout_secs: u64,
) -> Result<u64, String> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Gagal membuat folder: {e}"))?;
    }

    let resp = timeout(Duration::from_secs(timeout_secs), http.get(url).send())
        .await
        .map_err(|_| "Download timeout".to_string())?
        .map_err(|e| format!("Gagal download: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("Download HTTP {}", resp.status()));
    }

    let file = File::create(dest).map_err(|e| format!("Gagal membuat file: {e}"))?;
    let mut writer = BufWriter::new(file);
    let mut total: u64 = 0;

    let mut stream = resp.bytes_stream();
    while let Some(chunk_res) = timeout(Duration::from_secs(45), stream.next())
        .await
        .map_err(|_| "Download stream timeout".to_string())?
    {
        let chunk = chunk_res.map_err(|e| format!("Gagal membaca stream: {e}"))?;
        writer
            .write_all(&chunk)
            .map_err(|e| format!("Gagal menulis file: {e}"))?;
        total += chunk.len() as u64;
    }
    writer
        .flush()
        .map_err(|e| format!("Gagal flush file: {e}"))?;

    Ok(total)
}

fn extract_first_zip_entry(zip_path: &Path, out_path: &Path) -> Result<u64, String> {
    let mut file = File::open(zip_path).map_err(|e| format!("Open zip error: {e}"))?;
    let mut header = [0u8; 30];
    file.read_exact(&mut header)
        .map_err(|e| format!("Read zip header error: {e}"))?;

    if &header[0..4] != b"PK\x03\x04" {
        return Err("Invalid ZIP signature".to_string());
    }

    let method = u16::from_le_bytes([header[8], header[9]]);
    let comp_size = u32::from_le_bytes([header[18], header[19], header[20], header[21]]) as u64;
    let name_len = u16::from_le_bytes([header[26], header[27]]) as u64;
    let extra_len = u16::from_le_bytes([header[28], header[29]]) as u64;
    let data_offset = 30 + name_len + extra_len;

    file.seek(SeekFrom::Start(data_offset))
        .map_err(|e| format!("Seek zip error: {e}"))?;

    let out_file = File::create(out_path).map_err(|e| format!("Create output error: {e}"))?;
    let mut writer = BufWriter::new(out_file);

    let written = match method {
        0 => {
            let mut reader = BufReader::new(file).take(comp_size);
            io::copy(&mut reader, &mut writer).map_err(|e| format!("Extract stored error: {e}"))?
        }
        8 => {
            let mut decoder = DeflateDecoder::new(BufReader::new(file));
            io::copy(&mut decoder, &mut writer)
                .map_err(|e| format!("Extract deflate error: {e}"))?
        }
        other => return Err(format!("Unsupported ZIP compression method: {other}")),
    };

    writer
        .flush()
        .map_err(|e| format!("Flush extracted file error: {e}"))?;
    Ok(written)
}

async fn ensure_local_deno(http: &Client, state: &AppState) -> Option<String> {
    let local = PathBuf::from(DENO_LOCAL_PATH);
    if local.is_file() && fs::metadata(&local).map(|m| m.len() > 10_000_000).unwrap_or(false) {
        let abs = fs::canonicalize(&local).unwrap_or(local);
        return Some(format!("deno:{}", abs.display()));
    }

    let asset = deno_release_asset()?;
    let url = format!("https://github.com/denoland/deno/releases/latest/download/{asset}");
    state.log(format!(
        "[Music] Downloading temporary fast JS runtime {asset}..."
    ));

    let zip_path = PathBuf::from(DENO_ZIP_PATH);
    if let Err(err) = download_to_file(http, &url, &zip_path, 90).await {
        let _ = fs::remove_file(&zip_path);
        state.log_err(format!("[Music] Deno download failed: {err}"));
        return None;
    }

    let extract_res = tokio::task::spawn_blocking({
        let zp = zip_path.clone();
        let lp = local.clone();
        move || extract_first_zip_entry(&zp, &lp)
    })
    .await;
    let _ = fs::remove_file(&zip_path);

    match extract_res {
        Ok(Ok(bytes)) if bytes > 10_000_000 => {}
        Ok(Err(err)) => {
            let _ = fs::remove_file(&local);
            state.log_err(format!(
                "[Music] Failed to extract Deno archive ({err}), falling back to QuickJS."
            ));
            return None;
        }
        _ => {
            let _ = fs::remove_file(&local);
            state.log_err("[Music] Deno extraction incomplete, falling back to QuickJS.");
            return None;
        }
    }

    make_executable(&local);

    let ok = timeout(
        Duration::from_secs(10),
        Command::new(&local).arg("--version").output(),
    )
    .await
    .ok()
    .and_then(Result::ok)
    .map(|o| o.status.success())
    .unwrap_or(false);

    if !ok {
        let _ = fs::remove_file(&local);
        state.log_err("[Music] Deno failed compatibility check on this host, falling back to QuickJS.");
        return None;
    }

    let abs = fs::canonicalize(&local).unwrap_or(local);
    state.log("[Music] Deno JS runtime ready.");
    Some(format!("deno:{}", abs.display()))
}

async fn ensure_local_qjs(http: &Client, state: &AppState) -> Option<String> {
    let local = PathBuf::from(QJS_LOCAL_PATH);
    if local.is_file() && fs::metadata(&local).map(|m| m.len() > 100_000).unwrap_or(false) {
        let abs = fs::canonicalize(&local).unwrap_or(local);
        return Some(format!("quickjs:{}", abs.display()));
    }

    let asset = qjs_release_asset()?;
    let url = format!("https://github.com/quickjs-ng/quickjs/releases/latest/download/{asset}");
    state.log(format!(
        "[Music] Downloading fallback JS runtime {asset} (~2.4 MB)..."
    ));

    let tmp = PathBuf::from(QJS_TMP_PATH);
    if download_to_file(http, &url, &tmp, 60).await.is_err() {
        let _ = fs::remove_file(&tmp);
        return None;
    }
    make_executable(&tmp);
    fs::rename(&tmp, &local).ok()?;

    let abs = fs::canonicalize(&local).unwrap_or(local);
    Some(format!("quickjs:{}", abs.display()))
}

async fn ensure_js_runtime(http: &Client, state: &AppState) -> Option<String> {
    if let Ok(out) = Command::new("deno").arg("--version").output().await {
        if out.status.success() {
            return Some("deno".to_string());
        }
    }
    if let Ok(out) = Command::new("node").arg("--version").output().await {
        if out.status.success() {
            return Some("node".to_string());
        }
    }
    if let Ok(out) = Command::new("bun").arg("--version").output().await {
        if out.status.success() {
            return Some("bun".to_string());
        }
    }

    if let Some(deno) = ensure_local_deno(http, state).await {
        return Some(deno);
    }

    if let Ok(out) = Command::new("qjs").arg("--help").output().await {
        if out.status.success() {
            return Some("quickjs".to_string());
        }
    }
    ensure_local_qjs(http, state).await
}

async fn ensure_ytdlp(http: &Client, state: &AppState) -> Result<(PathBuf, bool), String> {
    if let Ok(out) = Command::new("yt-dlp").arg("--version").output().await {
        if out.status.success() {
            return Ok((PathBuf::from("yt-dlp"), false));
        }
    }

    let local = PathBuf::from(YTDLP_LOCAL_PATH);
    if local.is_file() && fs::metadata(&local).map(|m| m.len() > 1_000_000).unwrap_or(false) {
        return Ok((local, true));
    }

    let asset = ytdlp_release_asset().ok_or_else(|| {
        "yt-dlp tidak ditemukan di PATH. Install yt-dlp dulu di sistem ini.".to_string()
    })?;
    let url = format!("https://github.com/yt-dlp/yt-dlp/releases/latest/download/{asset}");
    state.log(format!("[Music] Downloading temporary {asset}..."));

    let tmp = PathBuf::from(YTDLP_TMP_PATH);
    let size = download_to_file(http, &url, &tmp, 120).await.map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("Gagal download yt-dlp: {e}")
    })?;
    make_executable(&tmp);

    fs::rename(&tmp, &local).map_err(|e| format!("Gagal memindahkan yt-dlp: {e}"))?;
    state.log(format!(
        "[Music] yt-dlp siap ({:.1} MB).",
        size as f64 / (1024.0 * 1024.0)
    ));
    Ok((local, true))
}

async fn run_ytdlp_resolve(
    ytdlp_bin: &Path,
    target: &str,
    format_selector: &str,
    cookies: Option<&str>,
    proxy: Option<&str>,
    js_runtime: Option<&str>,
    extractor_args: Option<&str>,
    timeout_secs: u64,
) -> Result<Value, String> {
    let _ = fs::create_dir_all(YTDLP_CACHE_DIR);
    let _ = fs::create_dir_all(DENO_CACHE_DIR);

    let mut cmd = Command::new(ytdlp_bin);
    cmd.kill_on_drop(true);
    cmd.env("DENO_DIR", DENO_CACHE_DIR);
    cmd.args([
        "--no-playlist",
        "--no-warnings",
        "--cache-dir",
        YTDLP_CACHE_DIR,
        "--no-check-certificates",
        "--socket-timeout",
        "15",
        "-f",
        format_selector,
        "--dump-single-json",
    ]);

    if let Some(rt) = js_runtime {
        cmd.args(["--no-js-runtimes", "--js-runtimes", rt]);
        cmd.args(["--remote-components", "ejs:github"]);
    }
    if let Some(c) = cookies {
        cmd.args(["--cookies", c]);
    }
    if let Some(p) = proxy {
        cmd.args(["--proxy", p]);
    }
    if let Some(ea) = extractor_args {
        cmd.args(["--extractor-args", ea]);
    }

    cmd.arg(target);

    let output = timeout(Duration::from_secs(timeout_secs), cmd.output())
        .await
        .map_err(|_| format!("Pencarian timeout ({timeout_secs} detik)"))?
        .map_err(|e| format!("Gagal menjalankan yt-dlp: {e}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let first_err = stderr
            .lines()
            .find(|l| l.contains("ERROR"))
            .unwrap_or(stderr.trim());
        return Err(first_err.chars().take(240).collect());
    }

    serde_json::from_slice(&output.stdout)
        .map_err(|e| format!("Output JSON yt-dlp tidak valid: {e}"))
}

fn clean_search_title(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut depth_paren = 0u32;
    let mut depth_bracket = 0u32;
    let mut depth_cjk = 0u32;
    for ch in raw.chars() {
        match ch {
            '(' => depth_paren += 1,
            ')' => depth_paren = depth_paren.saturating_sub(1),
            '[' => depth_bracket += 1,
            ']' => depth_bracket = depth_bracket.saturating_sub(1),
            '【' => depth_cjk += 1,
            '】' => depth_cjk = depth_cjk.saturating_sub(1),
            _ if depth_paren == 0 && depth_bracket == 0 && depth_cjk == 0 => out.push(ch),
            _ => {}
        }
    }
    let cleaned = out.split_whitespace().collect::<Vec<_>>().join(" ");
    if cleaned.len() >= 3 {
        cleaned
    } else {
        raw.trim().to_string()
    }
}

fn decode_basic_html_entities(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
}

async fn fetch_youtube_title_fallback(http: &Client, url: &str) -> Option<String> {
    // 1. Try YouTube oEmbed API (fast, no cookies needed) — return clean title ONLY
    // (avoid appending random YouTube uploader channel names that break SoundCloud search)
    let oembed_url = format!("https://www.youtube.com/oembed?url={url}&format=json");
    if let Ok(Ok(resp)) = timeout(Duration::from_secs(8), http.get(&oembed_url).send()).await {
        if resp.status().is_success() {
            if let Ok(Ok(json)) = timeout(Duration::from_secs(8), resp.json::<Value>()).await {
                if let Some(title) = json.get("title").and_then(Value::as_str) {
                    let clean = title.trim();
                    if !clean.is_empty() {
                        return Some(clean.to_string());
                    }
                }
            }
        }
    }

    // 2. Fallback: parse <title>...</title> from YouTube watch page HTML
    let resp = timeout(
        Duration::from_secs(10),
        http.get(url)
            .header(
                "User-Agent",
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/126.0.0.0 Safari/537.36",
            )
            .header("Accept-Language", "en-US,en;q=0.9")
            .send(),
    )
    .await
    .ok()?
    .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let html = timeout(Duration::from_secs(10), resp.text()).await.ok()?.ok()?;
    let start = html.find("<title>")? + 7;
    let end = html[start..].find("</title>")?;
    let raw_title = decode_basic_html_entities(&html[start..start + end]);
    let clean = raw_title
        .trim()
        .strip_suffix(" - YouTube")
        .unwrap_or(raw_title.trim())
        .trim();
    if clean.is_empty() || clean.eq_ignore_ascii_case("YouTube") {
        None
    } else {
        Some(clean.to_string())
    }
}

fn value_to_track(
    val: &Value,
    fallback_query: &str,
    requested_by: String,
    requested_by_id: Option<u64>,
    source_tag: Option<&str>,
) -> Result<Track, String> {
    let entry = val.pointer("/entries/0").unwrap_or(val);

    let stream_url = entry
        .get("url")
        .and_then(Value::as_str)
        .map(String::from)
        .ok_or_else(|| "Tidak ditemukan stream audio untuk lagu ini.".to_string())?;

    let title = entry
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("Unknown Title")
        .to_string();
    let mut author = entry
        .get("artist")
        .or_else(|| entry.get("channel"))
        .or_else(|| entry.get("uploader"))
        .and_then(Value::as_str)
        .unwrap_or("Unknown Artist")
        .to_string();
    if let Some(tag) = source_tag {
        if !author.contains(tag) {
            author = format!("{author} ({tag})");
        }
    }
    let thumbnail = entry
        .get("thumbnail")
        .and_then(Value::as_str)
        .map(String::from);
    let webpage_url = entry
        .get("webpage_url")
        .or_else(|| entry.get("original_url"))
        .and_then(Value::as_str)
        .unwrap_or(fallback_query)
        .to_string();
    let duration_secs = entry
        .get("duration")
        .and_then(|v| v.as_u64().or_else(|| v.as_f64().map(|f| f as u64)));
    let ext = entry
        .get("ext")
        .and_then(Value::as_str)
        .unwrap_or("mp3")
        .to_string();
    let user_agent = entry
        .pointer("/http_headers/User-Agent")
        .and_then(Value::as_str)
        .map(String::from);

    Ok(Track {
        title,
        author,
        thumbnail,
        webpage_url: webpage_url.clone(),
        stream_url,
        lazy_query: Some(webpage_url),
        ext,
        duration_secs,
        requested_by,
        requested_by_id,
        user_agent,
    })
}

async fn verify_stream_accessible(http: &Client, track: &Track) -> Result<(), String> {
    let mut req = http.get(&track.stream_url).header("Range", "bytes=0-1");
    if let Some(ref ua) = track.user_agent {
        req = req.header("User-Agent", ua);
    }
    match timeout(Duration::from_secs(8), req.send()).await {
        Ok(Ok(resp)) => {
            let status = resp.status();
            if status.is_success() || status.as_u16() == 206 {
                Ok(())
            } else {
                Err(format!("Stream URL mengembalikan HTTP {status}"))
            }
        }
        Ok(Err(e)) => Err(format!("Gagal cek stream URL: {e}")),
        Err(_) => Err("Timeout saat cek stream URL".to_string()),
    }
}

async fn resolve_youtube_with_deno(
    http: &Client,
    state: &AppState,
    ytdlp_bin: &Path,
    yt_target: &str,
    cookies: Option<&str>,
    fallback_query: &str,
    requested_by: &str,
    requested_by_id: Option<u64>,
) -> Result<Track, String> {
    let js_runtime = ensure_js_runtime(http, state).await;
    let timeout_secs = if js_runtime
        .as_deref()
        .map(|r| r.starts_with("quickjs"))
        .unwrap_or(false)
    {
        80
    } else {
        45
    };

    let proxy = state.config.ytdlp_proxy.as_deref();
    let val = match run_ytdlp_resolve(
        ytdlp_bin,
        yt_target,
        YT_FORMAT_SELECTOR,
        cookies,
        proxy,
        js_runtime.as_deref(),
        None,
        timeout_secs,
    )
    .await
    {
        Ok(v) => v,
        Err(first_err) => {
            if cookies.is_some() {
                state.log_err(format!(
                    "[Music] YouTube with cookies failed ({first_err}), retrying without cookies..."
                ));
                run_ytdlp_resolve(
                    ytdlp_bin,
                    yt_target,
                    YT_FORMAT_SELECTOR,
                    None,
                    proxy,
                    js_runtime.as_deref(),
                    None,
                    timeout_secs,
                )
                .await
                .map_err(|_| first_err)?
            } else {
                return Err(first_err);
            }
        }
    };

    let track = value_to_track(
        &val,
        fallback_query,
        requested_by.to_string(),
        requested_by_id,
        None,
    )?;

    // Ensure googlevideo URL is actually playable (not HTTP 403 Forbidden)
    verify_stream_accessible(http, &track).await?;
    Ok(track)
}

async fn resolve_soundcloud(
    ytdlp_bin: &Path,
    target: &str,
    fallback_query: &str,
    requested_by: &str,
    requested_by_id: Option<u64>,
) -> Result<Track, String> {
    let val =
        run_ytdlp_resolve(ytdlp_bin, target, SC_FORMAT_SELECTOR, None, None, None, None, 35).await?;
    value_to_track(
        &val,
        fallback_query,
        requested_by.to_string(),
        requested_by_id,
        Some("SoundCloud"),
    )
}

pub async fn resolve_ytdlp_track(
    http: &Client,
    state: &AppState,
    raw_query: &str,
    requested_by: String,
    requested_by_id: Option<u64>,
) -> Result<Track, String> {
    let query = raw_query.trim();
    if query.is_empty() {
        return Err("Masukkan judul lagu, link YouTube, Spotify, atau SoundCloud.".to_string());
    }

    if let Some(ext) = is_direct_audio_url(query) {
        let title = query
            .rsplit('/')
            .next()
            .and_then(|s| s.split('?').next())
            .filter(|s| !s.is_empty())
            .unwrap_or("Direct Audio Stream")
            .to_string();
        return Ok(Track {
            title,
            author: "Direct Stream".to_string(),
            thumbnail: None,
            webpage_url: query.to_string(),
            stream_url: query.to_string(),
            lazy_query: None,
            ext: ext.to_string(),
            duration_secs: None,
            requested_by,
            requested_by_id,
            user_agent: None,
        });
    }

    let _op_guard = ytdlp_op_lock().lock().await;
    let (ytdlp_bin, is_local_temp) = ensure_ytdlp(http, state).await?;

    let is_url = query.starts_with("http://") || query.starts_with("https://");
    let cookies_owned = find_cookies_file(state);
    let cookies = cookies_owned.as_deref();
    if let Some(c) = cookies {
        inspect_cookies_file(c, state);
    }

    let track_res: Result<Track, String> = if is_soundcloud_url(query) {
        // 1. Direct SoundCloud URL — instant, zero cookies, zero Deno
        resolve_soundcloud(&ytdlp_bin, query, query, &requested_by, requested_by_id).await
    } else if !is_url && cookies.is_none() {
        // 2. Text search / Spotify track WITHOUT cookies:
        //    Try SoundCloud FIRST (zero cookies, zero Deno download, never blocked on VPS IPs!),
        //    then fall back to YouTube + Deno if not found on SoundCloud.
        let sc_target = format!("scsearch1:{query}");
        match resolve_soundcloud(&ytdlp_bin, &sc_target, query, &requested_by, requested_by_id)
            .await
        {
            Ok(track) => Ok(track),
            Err(sc_err) => {
                state.log(format!(
                    "[Music] SoundCloud tidak menemukan '{query}' ({sc_err}), mencoba YouTube..."
                ));
                let yt_target = format!("ytsearch1:{query}");
                resolve_youtube_with_deno(
                    http,
                    state,
                    &ytdlp_bin,
                    &yt_target,
                    None,
                    query,
                    &requested_by,
                    requested_by_id,
                )
                .await
            }
        }
    } else {
        // 3. YouTube / YT Music URL (or text search WITH cookies.txt):
        //    Try YouTube default client + Deno (+ cookies if present) with HTTP 200 verification,
        //    then automatically fall back to SoundCloud if YouTube blocks the VPS IP.
        let yt_target = if is_url {
            query.to_string()
        } else {
            format!("ytsearch1:{query}")
        };

        match resolve_youtube_with_deno(
            http,
            state,
            &ytdlp_bin,
            &yt_target,
            cookies,
            query,
            &requested_by,
            requested_by_id,
        )
        .await
        {
            Ok(track) => Ok(track),
            Err(yt_err) => {
                let sc_search_query = if !is_url {
                    Some(query.to_string())
                } else if is_youtube_url(query) {
                    state.log("[Music] YouTube gagal/diblokir, mengambil judul untuk fallback SoundCloud...");
                    fetch_youtube_title_fallback(http, query).await
                } else {
                    None
                };

                if let Some(sc_q) = sc_search_query {
                    let clean_q = clean_search_title(&sc_q);
                    state.log(format!(
                        "[Music] Fallback ke SoundCloud untuk: '{clean_q}'"
                    ));
                    let sc_target = format!("scsearch1:{clean_q}");
                    match resolve_soundcloud(
                        &ytdlp_bin,
                        &sc_target,
                        query,
                        &requested_by,
                        requested_by_id,
                    )
                    .await
                    {
                        Ok(track) => Ok(track),
                        Err(_) => Err(format!(
                            "YouTube memblokir IP VPS ({yt_err}) dan lagu '{clean_q}' tidak tersedia di SoundCloud. Coba cari judul lain, link Spotify, link SoundCloud, atau set YTDLP_PROXY di .env."
                        )),
                    }
                } else {
                    Err(format!("Gagal memutar URL ini: {yt_err}"))
                }
            }
        }
    };

    if is_local_temp && !state.config.ytdlp_keep_binary {
        cleanup_local_ytdlp(state);
    }

    track_res
}
