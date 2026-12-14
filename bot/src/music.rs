use std::{
    env, fs,
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc as std_mpsc, Arc,
    },
    time::Duration,
};

use reqwest::Client;
use serde_json::Value;
use symphonia::core::{
    codecs::CODEC_TYPE_OPUS,
    errors::Error as SymphoniaError,
    formats::FormatOptions,
    io::{MediaSource, MediaSourceStream},
    meta::MetadataOptions,
    probe::Hint,
};
use tokio::{
    process::Command,
    sync::{mpsc, watch, Mutex},
    time::timeout,
};

use crate::{
    discord_ui,
    state::{AppState, BotCommand, MusicCommand, OpusFrame, Track},
};

const YTDLP_LOCAL_PATH: &str = ".bin/yt-dlp";
const YTDLP_TMP_PATH: &str = ".bin/yt-dlp.tmp";
const QJS_LOCAL_PATH: &str = ".bin/qjs";
const QJS_TMP_PATH: &str = ".bin/qjs.tmp";

static YTDLP_OP_LOCK: std::sync::OnceLock<Mutex<()>> = std::sync::OnceLock::new();

fn ytdlp_op_lock() -> &'static Mutex<()> {
    YTDLP_OP_LOCK.get_or_init(|| Mutex::new(()))
}

pub fn cleanup_local_ytdlp(state: &AppState) {
    let mut removed = false;
    for path in [YTDLP_LOCAL_PATH, YTDLP_TMP_PATH, QJS_LOCAL_PATH, QJS_TMP_PATH] {
        if Path::new(path).is_file() && fs::remove_file(path).is_ok() {
            removed = true;
        }
    }
    if removed {
        state.log("[Music] Deleted temporary yt-dlp/qjs binaries to free storage.");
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

async fn ensure_js_runtime(http: &Client, state: &AppState) -> Option<String> {
    // 1. Check existing JS runtimes in PATH
    if let Ok(out) = Command::new("deno").arg("--version").output().await {
        if out.status.success() {
            return Some("deno".to_string());
        }
    }
    if let Ok(out) = Command::new("qjs").arg("--help").output().await {
        if out.status.success() {
            return Some("quickjs".to_string());
        }
    }
    if let Ok(out) = Command::new("node").arg("--version").output().await {
        if out.status.success() {
            return Some("node".to_string());
        }
    }

    // 2. Check cached .bin/qjs
    let local = PathBuf::from(QJS_LOCAL_PATH);
    if local.is_file() && fs::metadata(&local).map(|m| m.len() > 100_000).unwrap_or(false) {
        let abs = fs::canonicalize(&local).unwrap_or(local);
        return Some(format!("quickjs:{}", abs.display()));
    }

    // 3. Download lightweight QuickJS-NG (~2.4 MB) on Linux so yt-dlp can solve YouTube JS challenges
    let asset = qjs_release_asset()?;
    let url = format!("https://github.com/quickjs-ng/quickjs/releases/latest/download/{asset}");
    state.log(format!("[Music] Downloading temporary JS runtime {asset} (~2.4 MB)..."));

    if let Some(parent) = local.parent() {
        let _ = fs::create_dir_all(parent);
    }

    let resp = timeout(Duration::from_secs(60), http.get(&url).send())
        .await
        .ok()?
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let bytes = timeout(Duration::from_secs(60), resp.bytes())
        .await
        .ok()?
        .ok()?;

    let tmp = PathBuf::from(QJS_TMP_PATH);
    fs::write(&tmp, &bytes).ok()?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = fs::metadata(&tmp) {
            let mut perms = meta.permissions();
            perms.set_mode(0o755);
            let _ = fs::set_permissions(&tmp, perms);
        }
    }

    fs::rename(&tmp, &local).ok()?;
    let abs = fs::canonicalize(&local).unwrap_or(local);
    Some(format!("quickjs:{}", abs.display()))
}

fn is_direct_opus_url(query: &str) -> Option<&'static str> {
    let lower = query.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return None;
    }
    let path_part = lower.split('?').next().unwrap_or(&lower);
    if path_part.ends_with(".ogg") || path_part.ends_with(".opus") {
        Some("ogg")
    } else if path_part.ends_with(".webm") || path_part.ends_with(".mkv") {
        Some("webm")
    } else {
        None
    }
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

/// Returns `(path, is_local_temp_binary)`
async fn ensure_ytdlp(http: &Client, state: &AppState) -> Result<(PathBuf, bool), String> {
    // 1. Check PATH first
    if let Ok(out) = Command::new("yt-dlp").arg("--version").output().await {
        if out.status.success() {
            return Ok((PathBuf::from("yt-dlp"), false));
        }
    }

    // 2. Check cached .bin/yt-dlp
    let local = PathBuf::from(YTDLP_LOCAL_PATH);
    if local.is_file() && fs::metadata(&local).map(|m| m.len() > 1_000_000).unwrap_or(false) {
        return Ok((local, true));
    }

    // 3. Auto-download standalone yt-dlp on Linux
    let asset = ytdlp_release_asset()
        .ok_or_else(|| "yt-dlp tidak ditemukan di PATH. Install yt-dlp dulu di sistem ini.".to_string())?;
    let url = format!("https://github.com/yt-dlp/yt-dlp/releases/latest/download/{asset}");
    state.log(format!("[Music] Downloading temporary {asset}..."));

    if let Some(parent) = local.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Gagal membuat folder .bin: {e}"))?;
    }

    let resp = timeout(Duration::from_secs(120), http.get(&url).send())
        .await
        .map_err(|_| "Download yt-dlp timeout".to_string())?
        .map_err(|e| format!("Gagal download yt-dlp: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("Download yt-dlp HTTP {}", resp.status()));
    }

    let bytes = timeout(Duration::from_secs(120), resp.bytes())
        .await
        .map_err(|_| "Download body yt-dlp timeout".to_string())?
        .map_err(|e| format!("Gagal membaca file yt-dlp: {e}"))?;

    let tmp = PathBuf::from(YTDLP_TMP_PATH);
    fs::write(&tmp, &bytes).map_err(|e| format!("Gagal menyimpan yt-dlp: {e}"))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&tmp)
            .map_err(|e| format!("metadata error: {e}"))?
            .permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&tmp, perms).map_err(|e| format!("chmod error: {e}"))?;
    }

    fs::rename(&tmp, &local).map_err(|e| format!("Gagal memindahkan yt-dlp: {e}"))?;
    state.log(format!(
        "[Music] yt-dlp siap ({:.1} MB).",
        bytes.len() as f64 / (1024.0 * 1024.0)
    ));
    Ok((local, true))
}

async fn run_ytdlp_resolve(
    ytdlp_bin: &Path,
    target: &str,
    cookies: Option<&str>,
    js_runtime: Option<&str>,
    extractor_args: Option<&str>,
) -> Result<Value, String> {
    let mut cmd = Command::new(ytdlp_bin);
    cmd.args([
        "--no-playlist",
        "--no-warnings",
        "--no-cache-dir",
        "--no-check-certificates",
        "-f",
        "251/250/249/ba[acodec=opus]/ba[ext=webm]/ba[ext=ogg]",
        "--dump-single-json",
    ]);

    if let Some(rt) = js_runtime {
        cmd.args(["--no-js-runtimes", "--js-runtimes", rt]);
        cmd.args(["--remote-components", "ejs:github"]);
    }
    if let Some(c) = cookies {
        cmd.args(["--cookies", c]);
    }
    if let Some(ea) = extractor_args {
        cmd.args(["--extractor-args", ea]);
    }

    cmd.arg(target);

    let output = timeout(Duration::from_secs(55), cmd.output())
        .await
        .map_err(|_| "Pencarian YouTube timeout (55 detik)".to_string())?
        .map_err(|e| format!("Gagal menjalankan yt-dlp: {e}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let first_err = stderr
            .lines()
            .find(|l| l.contains("ERROR"))
            .unwrap_or(stderr.trim());
        return Err(first_err.chars().take(240).collect());
    }

    let val: Value = serde_json::from_slice(&output.stdout)
        .map_err(|e| format!("Output JSON yt-dlp tidak valid: {e}"))?;
    Ok(val)
}

pub enum ResolvedInput {
    Single(Track),
    Playlist { name: String, tracks: Vec<Track> },
}

fn normalize_youtube_music_url(query: &str) -> String {
    let lower = query.to_ascii_lowercase();
    if lower.contains("music.youtube.com/watch") {
        // Extract v=<video_id> so yt-dlp plays the exact song cleanly without YTM mix quirks
        if let Some(q_idx) = query.find('?') {
            for pair in query[q_idx + 1..].split('&') {
                if let Some(vid) = pair.strip_prefix("v=") {
                    let clean_vid = vid.split('#').next().unwrap_or(vid).trim();
                    if !clean_vid.is_empty() {
                        return format!("https://www.youtube.com/watch?v={clean_vid}");
                    }
                }
            }
        }
    }
    query.to_string()
}

fn is_spotify_url(query: &str) -> bool {
    let lower = query.to_ascii_lowercase();
    lower.contains("open.spotify.com/")
        || lower.contains("spotify.link/")
        || lower.contains("spoti.fi/")
        || lower.contains("spotify.app.link/")
}

fn parse_spotify_kind_and_id(url: &str) -> Option<(&'static str, String)> {
    let clean = url.split('?').next().unwrap_or(url).split('#').next().unwrap_or(url);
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

async fn resolve_spotify_input(
    http: &Client,
    state: &AppState,
    raw_url: &str,
    requested_by: String,
    requested_by_id: Option<u64>,
) -> Result<ResolvedInput, String> {
    let mut final_url = raw_url.to_string();

    // Follow short links (spotify.link / spoti.fi)
    if parse_spotify_kind_and_id(&final_url).is_none() {
        if let Ok(resp) = timeout(
            Duration::from_secs(12),
            http.get(&final_url)
                .header("User-Agent", "Mozilla/5.0")
                .send(),
        )
        .await
        {
            if let Ok(r) = resp {
                final_url = r.url().to_string();
            }
        }
    }

    let (kind, id) = parse_spotify_kind_and_id(&final_url)
        .ok_or_else(|| "Link Spotify tidak dikenali (gunakan link track, album, atau playlist Spotify).".to_string())?;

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
                // Fallback to Spotify oEmbed
                let oembed_url = format!("https://open.spotify.com/oembed?url={final_url}");
                let oe = http
                    .get(&oembed_url)
                    .send()
                    .await
                    .ok()
                    .and_then(|r| Some(r));
                let title = if let Some(r) = oe {
                    r.json::<Value>()
                        .await
                        .ok()
                        .and_then(|v| v.get("title").and_then(Value::as_str).map(String::from))
                        .unwrap_or_default()
                } else {
                    String::new()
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
                "[Music] Spotify track detected: '{title}' by '{artists}' -> searching YouTube..."
            ));
            let mut track =
                resolve_ytdlp_track(http, state, &search_query, requested_by, requested_by_id)
                    .await?;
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
                    stream_url: String::new(),
                    lazy_query: Some(search_q),
                    ext: "webm".to_string(),
                    duration_secs: dur_secs,
                    requested_by: requested_by.clone(),
                    requested_by_id,
                    user_agent: None,
                });
            }

            if tracks.is_empty() {
                return Err("Tidak ada lagu yang bisa dibaca dari link Spotify tersebut.".to_string());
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

pub async fn resolve_input(
    http: &Client,
    state: &AppState,
    raw_query: &str,
    requested_by: String,
    requested_by_id: Option<u64>,
) -> Result<ResolvedInput, String> {
    let query = raw_query.trim();
    if query.is_empty() {
        return Err("Masukkan judul lagu, link YouTube / YouTube Music, atau link Spotify.".to_string());
    }

    if is_spotify_url(query) {
        return resolve_spotify_input(http, state, query, requested_by, requested_by_id).await;
    }

    let normalized = normalize_youtube_music_url(query);
    let track = resolve_ytdlp_track(http, state, &normalized, requested_by, requested_by_id).await?;
    Ok(ResolvedInput::Single(track))
}

async fn resolve_ytdlp_track(
    http: &Client,
    state: &AppState,
    raw_query: &str,
    requested_by: String,
    requested_by_id: Option<u64>,
) -> Result<Track, String> {
    let query = raw_query.trim();
    if query.is_empty() {
        return Err("Masukkan judul lagu atau link YouTube.".to_string());
    }

    if let Some(ext) = is_direct_opus_url(query) {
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

    // Serialize yt-dlp download -> resolve -> cleanup so concurrent /play calls never race
    // and only 1 yt-dlp process runs at a time (protects 512 MB RAM & frees ~41 MB disk right after)
    let _op_guard = ytdlp_op_lock().lock().await;

    let (ytdlp_bin, is_local_temp) = ensure_ytdlp(http, state).await?;
    let js_runtime = ensure_js_runtime(http, state).await;
    let target = if query.starts_with("http://") || query.starts_with("https://") {
        query.to_string()
    } else {
        format!("ytsearch1:{query}")
    };

    let cookies = state.config.ytdlp_cookies.as_deref();

    // Primary attempt: default YouTube clients with JS runtime (QuickJS/Deno/Node) so format 251 Opus is unlocked
    let resolve_res = match run_ytdlp_resolve(
        &ytdlp_bin,
        &target,
        cookies,
        js_runtime.as_deref(),
        None,
    )
    .await
    {
        Ok(v) => Ok(v),
        Err(first_err) => {
            state.log_err(format!(
                "[Music] First yt-dlp attempt failed ({first_err}), retrying with web/tv clients..."
            ));
            run_ytdlp_resolve(
                &ytdlp_bin,
                &target,
                cookies,
                js_runtime.as_deref(),
                Some("youtube:player_client=tv,web,mweb"),
            )
            .await
            .map_err(|second_err| {
                if second_err.contains("Sign in") || second_err.contains("bot") {
                    format!(
                        "YouTube memblokir IP VPS sementara ({second_err}). Upload file `cookies.txt` ke folder server untuk mengatasinya."
                    )
                } else {
                    format!("Gagal mencari lagu: {second_err}")
                }
            })
        }
    };

    if is_local_temp && !state.config.ytdlp_keep_binary {
        cleanup_local_ytdlp(state);
    }

    let val = resolve_res?;

    let entry = if let Some(first) = val.pointer("/entries/0") {
        first
    } else {
        &val
    };

    let stream_url = entry
        .get("url")
        .and_then(Value::as_str)
        .map(String::from)
        .ok_or_else(|| "Tidak ditemukan stream audio Opus untuk lagu ini.".to_string())?;

    let title = entry
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("Unknown Title")
        .to_string();
    let author = entry
        .get("artist")
        .or_else(|| entry.get("channel"))
        .or_else(|| entry.get("uploader"))
        .and_then(Value::as_str)
        .unwrap_or("YouTube")
        .to_string();
    let thumbnail = entry
        .get("thumbnail")
        .and_then(Value::as_str)
        .map(String::from);
    let webpage_url = entry
        .get("webpage_url")
        .or_else(|| entry.get("original_url"))
        .and_then(Value::as_str)
        .unwrap_or(query)
        .to_string();
    let duration_secs = entry
        .get("duration")
        .and_then(|v| v.as_u64().or_else(|| v.as_f64().map(|f| f as u64)));
    let ext = entry
        .get("ext")
        .and_then(Value::as_str)
        .unwrap_or("webm")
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

struct ChannelReader {
    rx: std::sync::Mutex<std_mpsc::Receiver<Vec<u8>>>,
    buf: Vec<u8>,
    pos: usize,
    eof: bool,
}

impl ChannelReader {
    fn new(rx: std_mpsc::Receiver<Vec<u8>>) -> Self {
        Self {
            rx: std::sync::Mutex::new(rx),
            buf: Vec::new(),
            pos: 0,
            eof: false,
        }
    }
}

impl Read for ChannelReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.eof {
            return Ok(0);
        }
        while self.pos >= self.buf.len() {
            let received = self
                .rx
                .lock()
                .map_err(|_| io::Error::other("channel lock poisoned"))?
                .recv();
            match received {
                Ok(chunk) => {
                    if chunk.is_empty() {
                        continue;
                    }
                    self.buf = chunk;
                    self.pos = 0;
                }
                Err(_) => {
                    self.eof = true;
                    return Ok(0);
                }
            }
        }
        let avail = self.buf.len() - self.pos;
        let to_copy = avail.min(out.len());
        out[..to_copy].copy_from_slice(&self.buf[self.pos..self.pos + to_copy]);
        self.pos += to_copy;
        Ok(to_copy)
    }
}

impl Seek for ChannelReader {
    fn seek(&mut self, _pos: SeekFrom) -> io::Result<u64> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "streaming source is not seekable",
        ))
    }
}

impl MediaSource for ChannelReader {
    fn is_seekable(&self) -> bool {
        false
    }

    fn byte_len(&self) -> Option<u64> {
        None
    }
}

async fn stream_track_opus(
    http: &Client,
    track: &Track,
    opus_tx: &mpsc::Sender<OpusFrame>,
    cancel_flag: Arc<AtomicBool>,
) -> Result<(), String> {
    let mut req = http.get(&track.stream_url);
    if let Some(ref ua) = track.user_agent {
        req = req.header("User-Agent", ua);
    }

    let mut resp = timeout(Duration::from_secs(20), req.send())
        .await
        .map_err(|_| "Timeout saat membuka stream audio".to_string())?
        .map_err(|e| format!("Gagal membuka stream audio: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("Stream audio mengembalikan HTTP {}", resp.status()));
    }

    let (byte_tx, byte_rx) = std_mpsc::sync_channel::<Vec<u8>>(32);
    let cancel_dl = Arc::clone(&cancel_flag);
    let download_task = tokio::spawn(async move {
        while !cancel_dl.load(Ordering::Relaxed) {
            match timeout(Duration::from_secs(25), resp.chunk()).await {
                Ok(Ok(Some(chunk))) => {
                    if byte_tx.send(chunk.to_vec()).is_err() {
                        break;
                    }
                }
                _ => break,
            }
        }
    });

    let ext = track.ext.clone();
    let opus_tx_clone = opus_tx.clone();
    let cancel_demux = Arc::clone(&cancel_flag);

    let demux_res = tokio::task::spawn_blocking(move || -> Result<(), String> {
        let reader = ChannelReader::new(byte_rx);
        let mss = MediaSourceStream::new(Box::new(reader), Default::default());

        let mut hint = Hint::new();
        if ext == "ogg" || ext == "opus" {
            hint.with_extension("ogg");
        } else {
            hint.with_extension("webm");
        }

        let probed = symphonia::default::get_probe()
            .format(
                &hint,
                mss,
                &FormatOptions::default(),
                &MetadataOptions::default(),
            )
            .map_err(|e| format!("Format audio tidak didukung (butuh Opus/WebM/Ogg): {e}"))?;

        let mut format = probed.format;
        let track_id = format
            .tracks()
            .iter()
            .find(|t| t.codec_params.codec == CODEC_TYPE_OPUS)
            .map(|t| t.id)
            .ok_or_else(|| "Stream tidak mengandung track Opus.".to_string())?;

        while !cancel_demux.load(Ordering::Relaxed) {
            match format.next_packet() {
                Ok(packet) => {
                    if packet.track_id() != track_id {
                        continue;
                    }
                    let data = packet.buf().to_vec();
                    if data.is_empty() {
                        continue;
                    }
                    let dur = packet.dur();
                    let samples = if dur > 0 && dur <= 5760 {
                        dur as u32
                    } else {
                        960
                    };
                    if opus_tx_clone
                        .blocking_send(OpusFrame { data, samples })
                        .is_err()
                    {
                        break;
                    }
                }
                Err(SymphoniaError::IoError(err)) if err.kind() == io::ErrorKind::UnexpectedEof => {
                    break;
                }
                Err(SymphoniaError::ResetRequired) => continue,
                Err(_) => break,
            }
        }

        Ok(())
    })
    .await
    .map_err(|e| format!("Demux task error: {e}"))?;

    cancel_flag.store(true, Ordering::Relaxed);
    download_task.abort();
    demux_res
}

fn shuffle_queue(queue: &mut std::collections::VecDeque<Track>) {
    let len = queue.len();
    if len <= 1 {
        return;
    }
    let mut seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x9E37_79B9_7F4A_7C15);
    if seed == 0 {
        seed = 0xCAFE_BABE_DEAD_BEEF;
    }
    for i in (1..len).rev() {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let j = (seed as usize) % (i + 1);
        queue.swap(i, j);
    }
}

pub fn spawn_music_player(
    state: Arc<AppState>,
    http: Client,
    opus_tx: mpsc::Sender<OpusFrame>,
    mut music_rx: mpsc::UnboundedReceiver<MusicCommand>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    tokio::spawn(async move {
        if !state.config.ytdlp_keep_binary {
            cleanup_local_ytdlp(&state);
        }
        let mut active_cancel: Option<Arc<AtomicBool>> = None;
        let mut active_handle: Option<tokio::task::JoinHandle<()>> = None;
        let (done_tx, mut done_rx) = mpsc::unbounded_channel::<Option<Track>>();

        loop {
            if *shutdown_rx.borrow() {
                break;
            }

            if active_handle.is_none() {
                let next_track = state
                    .music_queue
                    .write()
                    .ok()
                    .and_then(|mut q| q.pop_front());

                if let Some(mut track) = next_track {
                    state.music_paused.store(false, Ordering::Relaxed);
                    if let Ok(mut np) = state.now_playing.write() {
                        *np = Some(track.clone());
                    }
                    if state.is_muted() {
                        state.send_cmd(BotCommand::SetMute(false));
                    }

                    let cancel = Arc::new(AtomicBool::new(false));
                    active_cancel = Some(Arc::clone(&cancel));
                    let http_c = http.clone();
                    let st_c = Arc::clone(&state);
                    let opus_tx_c = opus_tx.clone();
                    let done_tx_c = done_tx.clone();

                    active_handle = Some(tokio::spawn(async move {
                        if track.stream_url.is_empty() {
                            if let Some(ref lq) = track.lazy_query {
                                st_c.log(format!("[Music] Resolving stream for: {}", track.title));
                                match resolve_ytdlp_track(
                                    &http_c,
                                    &st_c,
                                    lq,
                                    track.requested_by.clone(),
                                    track.requested_by_id,
                                )
                                .await
                                {
                                    Ok(resolved) => {
                                        track.stream_url = resolved.stream_url;
                                        track.ext = resolved.ext;
                                        track.user_agent = resolved.user_agent;
                                        if track.thumbnail.is_none() {
                                            track.thumbnail = resolved.thumbnail;
                                        }
                                        if track.duration_secs.is_none() {
                                            track.duration_secs = resolved.duration_secs;
                                        }
                                        if let Ok(mut np) = st_c.now_playing.write() {
                                            *np = Some(track.clone());
                                        }
                                    }
                                    Err(err) => {
                                        st_c.log_err(format!(
                                            "[Music] Failed resolving '{}': {err}",
                                            track.title
                                        ));
                                        let _ = done_tx_c.send(None);
                                        return;
                                    }
                                }
                            }
                        }

                        if cancel.load(Ordering::Relaxed) {
                            let _ = done_tx_c.send(None);
                            return;
                        }

                        st_c.log(format!("[Music] Now playing: {}", track.title));
                        discord_ui::sync_music_panel(&http_c, &st_c).await;

                        if let Err(err) =
                            stream_track_opus(&http_c, &track, &opus_tx_c, Arc::clone(&cancel)).await
                        {
                            st_c.log_err(format!("[Music] Playback error ({}): {err}", track.title));
                        }

                        if cancel.load(Ordering::Relaxed) {
                            let _ = done_tx_c.send(None);
                        } else {
                            let _ = done_tx_c.send(Some(track));
                        }
                    }));
                }
            }

            tokio::select! {
                biased;

                changed = shutdown_rx.changed() => {
                    if changed.is_err() || *shutdown_rx.borrow() {
                        break;
                    }
                }

                Some(finished_opt) = done_rx.recv() => {
                    active_handle = None;
                    active_cancel = None;
                    if let Ok(mut np) = state.now_playing.write() {
                        *np = None;
                    }

                    if let Some(mut finished) = finished_opt {
                        let loop_mode = state.loop_mode();
                        if loop_mode == 1 {
                            // Loop single track
                            finished.stream_url.clear();
                            if let Ok(mut q) = state.music_queue.write() {
                                q.push_front(finished);
                            }
                        } else {
                            let for_autoplay = finished.clone();
                            let mut hist_copy = finished.clone();
                            hist_copy.stream_url.clear();
                            if let Ok(mut hist) = state.music_history.write() {
                                if hist.len() >= 20 {
                                    hist.pop_front();
                                }
                                hist.push_back(hist_copy);
                            }

                            if loop_mode == 2 {
                                finished.stream_url.clear();
                                if let Ok(mut q) = state.music_queue.write() {
                                    q.push_back(finished);
                                }
                            } else {
                                let queue_empty = state
                                    .music_queue
                                    .read()
                                    .map(|q| q.is_empty())
                                    .unwrap_or(true);
                                if queue_empty && state.is_autoplay() {
                                    let ap_query = format!("{} {} official audio", for_autoplay.author, for_autoplay.title);
                                    let ap_track = Track {
                                        title: format!("AutoPlay ({})", for_autoplay.author),
                                        author: for_autoplay.author.clone(),
                                        thumbnail: None,
                                        webpage_url: for_autoplay.webpage_url.clone(),
                                        stream_url: String::new(),
                                        lazy_query: Some(format!("ytsearch2:{ap_query}")),
                                        ext: "webm".to_string(),
                                        duration_secs: None,
                                        requested_by: "AutoPlay".to_string(),
                                        requested_by_id: None,
                                        user_agent: None,
                                    };
                                    // Use a clean search query via resolve_ytdlp_track
                                    let mut ap_clean = ap_track;
                                    ap_clean.lazy_query = Some(format!("{} songs mix", for_autoplay.author));
                                    if let Ok(mut q) = state.music_queue.write() {
                                        q.push_back(ap_clean);
                                    }
                                    state.log(format!("[Music] AutoPlay queued related track for '{}'", for_autoplay.author));
                                }
                            }
                        }
                    }

                    let still_empty = state
                        .music_queue
                        .read()
                        .map(|q| q.is_empty())
                        .unwrap_or(true);
                    if still_empty {
                        discord_ui::sync_music_panel(&http, &state).await;
                    }
                }

                Some(cmd) = music_rx.recv() => {
                    match cmd {
                        MusicCommand::Enqueue(track) => {
                            if let Ok(mut q) = state.music_queue.write() {
                                q.push_back(track);
                            }
                            if state.current_track().is_some() {
                                discord_ui::sync_music_panel(&http, &state).await;
                            }
                        }
                        MusicCommand::Back => {
                            let prev = state
                                .music_history
                                .write()
                                .ok()
                                .and_then(|mut h| h.pop_back());
                            if let Some(mut prev_track) = prev {
                                prev_track.stream_url.clear();
                                if let Some(mut cur) = state.current_track() {
                                    cur.stream_url.clear();
                                    if let Ok(mut q) = state.music_queue.write() {
                                        q.push_front(cur);
                                    }
                                }
                                if let Ok(mut q) = state.music_queue.write() {
                                    q.push_front(prev_track);
                                }
                                state.music_paused.store(false, Ordering::Relaxed);
                                if let Some(cancel) = active_cancel.take() {
                                    cancel.store(true, Ordering::Relaxed);
                                }
                                if let Some(handle) = active_handle.take() {
                                    handle.abort();
                                }
                                {
                                    let mut rx = state.opus_rx.lock().await;
                                    while rx.try_recv().is_ok() {}
                                }
                                if let Ok(mut np) = state.now_playing.write() {
                                    *np = None;
                                }
                                state.log("[Music] Going back to previous track.");
                            }
                        }
                        MusicCommand::Skip => {
                            if let Some(mut cur) = state.current_track() {
                                cur.stream_url.clear();
                                if let Ok(mut hist) = state.music_history.write() {
                                    if hist.len() >= 20 {
                                        hist.pop_front();
                                    }
                                    hist.push_back(cur);
                                }
                            }
                            state.music_paused.store(false, Ordering::Relaxed);
                            if let Some(cancel) = active_cancel.take() {
                                cancel.store(true, Ordering::Relaxed);
                            }
                            if let Some(handle) = active_handle.take() {
                                handle.abort();
                            }
                            {
                                let mut rx = state.opus_rx.lock().await;
                                while rx.try_recv().is_ok() {}
                            }
                            if let Ok(mut np) = state.now_playing.write() {
                                *np = None;
                            }
                            state.log("[Music] Track skipped.");
                            let queue_empty = state.music_queue.read().map(|q| q.is_empty()).unwrap_or(true);
                            if queue_empty {
                                discord_ui::sync_music_panel(&http, &state).await;
                            }
                        }
                        MusicCommand::Stop => {
                            state.music_paused.store(false, Ordering::Relaxed);
                            if let Ok(mut q) = state.music_queue.write() {
                                q.clear();
                            }
                            if let Some(cancel) = active_cancel.take() {
                                cancel.store(true, Ordering::Relaxed);
                            }
                            if let Some(handle) = active_handle.take() {
                                handle.abort();
                            }
                            {
                                let mut rx = state.opus_rx.lock().await;
                                while rx.try_recv().is_ok() {}
                            }
                            if let Ok(mut np) = state.now_playing.write() {
                                *np = None;
                            }
                            state.log("[Music] Playback stopped and queue cleared.");
                            discord_ui::sync_music_panel(&http, &state).await;
                        }
                        MusicCommand::TogglePause => {
                            let new_val = !state.is_music_paused();
                            state.music_paused.store(new_val, Ordering::Relaxed);
                            state.log(if new_val {
                                "[Music] Playback paused."
                            } else {
                                "[Music] Playback resumed."
                            });
                            discord_ui::sync_music_panel(&http, &state).await;
                        }
                        MusicCommand::Shuffle => {
                            if let Ok(mut q) = state.music_queue.write() {
                                shuffle_queue(&mut q);
                            }
                            state.log("[Music] Queue shuffled.");
                            discord_ui::sync_music_panel(&http, &state).await;
                        }
                        MusicCommand::CycleLoop => {
                            let next = (state.loop_mode() + 1) % 3;
                            state.loop_mode.store(next, Ordering::Relaxed);
                            state.log(format!("[Music] Loop mode: {}", state.loop_mode_label()));
                            discord_ui::sync_music_panel(&http, &state).await;
                        }
                        MusicCommand::ToggleAutoplay => {
                            let next = !state.is_autoplay();
                            state.autoplay.store(next, Ordering::Relaxed);
                            state.log(format!("[Music] AutoPlay: {}", if next { "ON" } else { "OFF" }));
                            discord_ui::sync_music_panel(&http, &state).await;
                        }
                    }
                }
            }
        }

        if let Some(cancel) = active_cancel {
            cancel.store(true, Ordering::Relaxed);
        }
        if let Some(handle) = active_handle {
            handle.abort();
        }
    });
}
