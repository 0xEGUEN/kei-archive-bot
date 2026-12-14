use std::{
    io::{self, Read, Seek, SeekFrom},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc as std_mpsc, Arc, Mutex,
    },
    time::Duration,
};

use reqwest::Client;
use rusty_opus::{Application, OpusEncoder};
use symphonia::core::{
    audio::SampleBuffer,
    codecs::{DecoderOptions, CODEC_TYPE_NULL, CODEC_TYPE_OPUS},
    errors::Error as SymphoniaError,
    formats::FormatOptions,
    io::{MediaSource, MediaSourceStream},
    meta::MetadataOptions,
    probe::Hint,
};
use tokio::{sync::mpsc, time::timeout};

use crate::state::{OpusFrame, Track};

const OPUS_SAMPLE_RATE: u32 = 48_000;
const OPUS_FRAME_SAMPLES: usize = 960; // 20 ms at 48 kHz
const OPUS_STEREO_SAMPLES: usize = OPUS_FRAME_SAMPLES * 2;
const OPUS_BITRATE_BPS: i32 = 96_000;

struct ChannelReader {
    rx: Mutex<std_mpsc::Receiver<Vec<u8>>>,
    buf: Vec<u8>,
    pos: usize,
    eof: bool,
}

impl ChannelReader {
    fn new(rx: std_mpsc::Receiver<Vec<u8>>) -> Self {
        Self {
            rx: Mutex::new(rx),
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

struct LinearStereoResampler {
    in_rate: u32,
    out_rate: u32,
    pos: f64,
    prev_l: f32,
    prev_r: f32,
    has_prev: bool,
}

impl LinearStereoResampler {
    fn new(in_rate: u32, out_rate: u32) -> Self {
        Self {
            in_rate: in_rate.max(8_000),
            out_rate,
            pos: 0.0,
            prev_l: 0.0,
            prev_r: 0.0,
            has_prev: false,
        }
    }

    fn push_interleaved(&mut self, samples: &[f32], channels: usize, out: &mut Vec<f32>) {
        if samples.is_empty() || channels == 0 {
            return;
        }
        let frames = samples.len() / channels;
        if frames == 0 {
            return;
        }

        if self.in_rate == self.out_rate {
            out.reserve(frames * 2);
            for i in 0..frames {
                let base = i * channels;
                let l = samples[base];
                let r = if channels >= 2 { samples[base + 1] } else { l };
                out.push(l.clamp(-1.0, 1.0));
                out.push(r.clamp(-1.0, 1.0));
            }
            return;
        }

        let step = self.in_rate as f64 / self.out_rate as f64;
        if !self.has_prev {
            let l0 = samples[0];
            let r0 = if channels >= 2 { samples[1] } else { l0 };
            self.prev_l = l0;
            self.prev_r = r0;
            self.has_prev = true;
        }

        let prev_l = self.prev_l;
        let prev_r = self.prev_r;
        let get_lr = |idx: isize| -> (f32, f32) {
            if idx < 0 {
                (prev_l, prev_r)
            } else {
                let base = (idx as usize) * channels;
                let l = samples[base];
                let r = if channels >= 2 { samples[base + 1] } else { l };
                (l, r)
            }
        };

        let max_pos = (frames - 1) as f64;
        while self.pos <= max_pos {
            let idx0 = self.pos.floor() as isize;
            let frac = (self.pos - idx0 as f64) as f32;
            let (l0, r0) = get_lr(idx0);
            let idx1 = (idx0 + 1).min((frames - 1) as isize);
            let (l1, r1) = get_lr(idx1);
            let l = l0 + (l1 - l0) * frac;
            let r = r0 + (r1 - r0) * frac;
            out.push(l.clamp(-1.0, 1.0));
            out.push(r.clamp(-1.0, 1.0));
            self.pos += step;
        }

        let (last_l, last_r) = get_lr((frames - 1) as isize);
        self.prev_l = last_l;
        self.prev_r = last_r;
        self.pos -= frames as f64;
    }
}

fn resolve_relative_url(base_url: &str, uri: &str) -> String {
    let u = uri.trim();
    if u.starts_with("http://") || u.starts_with("https://") {
        return u.to_string();
    }
    if u.starts_with("//") {
        return format!("https:{u}");
    }
    if u.starts_with('/') {
        if let Some(scheme_end) = base_url.find("://") {
            let rest = &base_url[scheme_end + 3..];
            if let Some(path_start) = rest.find('/') {
                return format!("{}{u}", &base_url[..scheme_end + 3 + path_start]);
            }
        }
        return format!("{}{u}", base_url.trim_end_matches('/'));
    }
    let clean_base = base_url.split('?').next().unwrap_or(base_url);
    match clean_base.rfind('/') {
        Some(idx) => format!("{}{u}", &clean_base[..=idx]),
        None => format!("{clean_base}/{u}"),
    }
}

fn parse_ext_x_map_uri(line: &str) -> Option<String> {
    let idx = line.find("URI=")?;
    let rest = &line[idx + 4..];
    if let Some(stripped) = rest.strip_prefix('"') {
        let end = stripped.find('"')?;
        Some(stripped[..end].to_string())
    } else {
        let end = rest.find(',').unwrap_or(rest.len());
        Some(rest[..end].trim().to_string())
    }
}

fn guess_ext_from_url(url: &str) -> Option<&'static str> {
    let clean = url
        .split('?')
        .next()
        .unwrap_or(url)
        .to_ascii_lowercase();
    if clean.ends_with(".ogg") || clean.ends_with(".opus") {
        Some("ogg")
    } else if clean.ends_with(".webm") || clean.ends_with(".mkv") {
        Some("webm")
    } else if clean.ends_with(".mp3") {
        Some("mp3")
    } else if clean.ends_with(".m4a") || clean.ends_with(".mp4") || clean.ends_with(".m4s") {
        Some("mp4")
    } else if clean.ends_with(".aac") {
        Some("aac")
    } else {
        None
    }
}

fn is_hls_playlist(url: &str, content_type: Option<&str>) -> bool {
    let clean = url.split('?').next().unwrap_or(url).to_ascii_lowercase();
    if clean.ends_with(".m3u8") || clean.ends_with(".m3u") {
        return true;
    }
    if let Some(ct) = content_type {
        let lower = ct.to_ascii_lowercase();
        if lower.contains("mpegurl") || lower.contains("m3u8") {
            return true;
        }
    }
    false
}

async fn fetch_hls_segments(
    http: &Client,
    playlist_url: &str,
    user_agent: Option<&str>,
    initial_body: String,
) -> Result<(Vec<String>, Option<String>), String> {
    let mut current_url = playlist_url.to_string();
    let mut body = initial_body;

    // If master playlist, follow the first variant URI
    if body.contains("#EXT-X-STREAM-INF") {
        let variant_uri = body
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty() && !l.starts_with('#'))
            .map(|u| resolve_relative_url(&current_url, u))
            .ok_or_else(|| "Playlist HLS tidak memiliki stream audio.".to_string())?;

        let mut req = http.get(&variant_uri);
        if let Some(ua) = user_agent {
            req = req.header("User-Agent", ua);
        }
        let resp = timeout(Duration::from_secs(20), req.send())
            .await
            .map_err(|_| "Timeout membuka HLS variant".to_string())?
            .map_err(|e| format!("Gagal membuka HLS variant: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("HLS variant HTTP {}", resp.status()));
        }
        body = timeout(Duration::from_secs(20), resp.text())
            .await
            .map_err(|_| "Timeout membaca HLS variant".to_string())?
            .map_err(|e| format!("Gagal membaca HLS variant: {e}"))?;
        current_url = variant_uri;
    }

    let mut urls = Vec::new();
    let mut detected_ext = None;

    for raw_line in body.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with("#EXT-X-MAP:") {
            if let Some(map_uri) = parse_ext_x_map_uri(line) {
                let full = resolve_relative_url(&current_url, &map_uri);
                if detected_ext.is_none() {
                    detected_ext = guess_ext_from_url(&full).map(String::from);
                }
                urls.push(full);
            }
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        let full = resolve_relative_url(&current_url, line);
        if detected_ext.is_none() {
            detected_ext = guess_ext_from_url(&full).map(String::from);
        }
        urls.push(full);
    }

    if urls.is_empty() {
        return Err("Playlist HLS kosong.".to_string());
    }

    Ok((urls, detected_ext))
}

fn normalize_hint_ext(ext: &str) -> Option<&'static str> {
    match ext.to_ascii_lowercase().as_str() {
        "ogg" | "opus" => Some("ogg"),
        "webm" | "mkv" => Some("webm"),
        "mp3" => Some("mp3"),
        "m4a" | "mp4" | "m4s" => Some("mp4"),
        "aac" => Some("aac"),
        _ => None,
    }
}

pub async fn stream_track_opus(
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

    let content_type = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .map(String::from);

    let (byte_tx, byte_rx) = std_mpsc::sync_channel::<Vec<u8>>(32);
    let cancel_dl = Arc::clone(&cancel_flag);
    let mut effective_ext = track.ext.clone();

    let download_task = if is_hls_playlist(&track.stream_url, content_type.as_deref()) {
        let body = timeout(Duration::from_secs(20), resp.text())
            .await
            .map_err(|_| "Timeout membaca playlist HLS".to_string())?
            .map_err(|e| format!("Gagal membaca playlist HLS: {e}"))?;

        let (segments, hls_ext) = fetch_hls_segments(
            http,
            &track.stream_url,
            track.user_agent.as_deref(),
            body,
        )
        .await?;

        if let Some(ext) = hls_ext {
            effective_ext = ext;
        }

        let http_dl = http.clone();
        let ua_dl = track.user_agent.clone();
        tokio::spawn(async move {
            for seg_url in segments {
                if cancel_dl.load(Ordering::Relaxed) {
                    break;
                }
                let mut sreq = http_dl.get(&seg_url);
                if let Some(ref ua) = ua_dl {
                    sreq = sreq.header("User-Agent", ua);
                }
                let Ok(Ok(mut sresp)) = timeout(Duration::from_secs(20), sreq.send()).await else {
                    break;
                };
                if !sresp.status().is_success() {
                    break;
                }
                while !cancel_dl.load(Ordering::Relaxed) {
                    match timeout(Duration::from_secs(25), sresp.chunk()).await {
                        Ok(Ok(Some(chunk))) => {
                            if byte_tx.send(chunk.to_vec()).is_err() {
                                return;
                            }
                        }
                        Ok(Ok(None)) => break,
                        _ => return,
                    }
                }
            }
        })
    } else {
        tokio::spawn(async move {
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
        })
    };

    let opus_tx_clone = opus_tx.clone();
    let cancel_demux = Arc::clone(&cancel_flag);

    let demux_res = tokio::task::spawn_blocking(move || -> Result<(), String> {
        let reader = ChannelReader::new(byte_rx);
        let mss = MediaSourceStream::new(Box::new(reader), Default::default());

        let mut hint = Hint::new();
        if let Some(ext_hint) = normalize_hint_ext(&effective_ext) {
            hint.with_extension(ext_hint);
        }

        let probed = symphonia::default::get_probe()
            .format(
                &hint,
                mss,
                &FormatOptions::default(),
                &MetadataOptions::default(),
            )
            .map_err(|e| format!("Format audio tidak didukung ({effective_ext}): {e}"))?;

        let mut format = probed.format;

        // Prefer native Opus track if present (zero-CPU passthrough), otherwise pick a decodable AUDIO track (skip video tracks like H.264 in MP4 format 18!)
        let codecs = symphonia::default::get_codecs();
        let selected_track = format
            .tracks()
            .iter()
            .find(|t| t.codec_params.codec == CODEC_TYPE_OPUS)
            .or_else(|| {
                format.tracks().iter().find(|t| {
                    t.codec_params.codec != CODEC_TYPE_NULL
                        && t.codec_params.sample_rate.is_some()
                        && codecs
                            .make(&t.codec_params, &DecoderOptions::default())
                            .is_ok()
                })
            })
            .or_else(|| {
                format.tracks().iter().find(|t| {
                    t.codec_params.codec != CODEC_TYPE_NULL
                        && codecs
                            .make(&t.codec_params, &DecoderOptions::default())
                            .is_ok()
                })
            })
            .ok_or_else(|| "Stream tidak mengandung track audio yang didukung.".to_string())?;

        let track_id = selected_track.id;
        let codec_params = selected_track.codec_params.clone();

        if codec_params.codec == CODEC_TYPE_OPUS {
            // Fast zero-CPU passthrough for native Opus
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
                            OPUS_FRAME_SAMPLES as u32
                        };
                        if opus_tx_clone
                            .blocking_send(OpusFrame { data, samples })
                            .is_err()
                        {
                            break;
                        }
                    }
                    Err(SymphoniaError::IoError(err))
                        if err.kind() == io::ErrorKind::UnexpectedEof =>
                    {
                        break;
                    }
                    Err(SymphoniaError::ResetRequired) => continue,
                    Err(_) => break,
                }
            }
            return Ok(());
        }

        // Universal pure-Rust decode (MP3 / AAC / M4A / MP4 / Vorbis) -> 48kHz stereo -> pure-Rust Opus encode
        let mut decoder = symphonia::default::get_codecs()
            .make(&codec_params, &DecoderOptions::default())
            .map_err(|e| format!("Decoder audio tidak tersedia: {e}"))?;

        let mut encoder = OpusEncoder::new(OPUS_SAMPLE_RATE as i32, 2, Application::Audio)
            .map_err(|e| format!("Opus encoder init error: {e:?}"))?;
        encoder.bitrate_bps = OPUS_BITRATE_BPS;

        let mut resampler: Option<LinearStereoResampler> = None;
        let mut pcm_48k: Vec<f32> = Vec::with_capacity(OPUS_STEREO_SAMPLES * 4);
        let mut opus_out = [0u8; 1500];

        while !cancel_demux.load(Ordering::Relaxed) {
            let packet = match format.next_packet() {
                Ok(p) => p,
                Err(SymphoniaError::IoError(err))
                    if err.kind() == io::ErrorKind::UnexpectedEof =>
                {
                    break;
                }
                Err(SymphoniaError::ResetRequired) => {
                    decoder.reset();
                    continue;
                }
                Err(_) => break,
            };

            if packet.track_id() != track_id {
                continue;
            }

            let decoded = match decoder.decode(&packet) {
                Ok(buf) => buf,
                Err(SymphoniaError::DecodeError(_)) => continue,
                Err(SymphoniaError::ResetRequired) => {
                    decoder.reset();
                    continue;
                }
                Err(_) => break,
            };

            let spec = *decoded.spec();
            let channels = spec.channels.count().max(1);
            let mut sample_buf = SampleBuffer::<f32>::new(decoded.capacity() as u64, spec);
            sample_buf.copy_interleaved_ref(decoded);

            let rs = resampler
                .get_or_insert_with(|| LinearStereoResampler::new(spec.rate, OPUS_SAMPLE_RATE));
            if rs.in_rate != spec.rate {
                *rs = LinearStereoResampler::new(spec.rate, OPUS_SAMPLE_RATE);
            }
            rs.push_interleaved(sample_buf.samples(), channels, &mut pcm_48k);

            while pcm_48k.len() >= OPUS_STEREO_SAMPLES {
                match encoder.encode(
                    &pcm_48k[..OPUS_STEREO_SAMPLES],
                    OPUS_FRAME_SAMPLES,
                    &mut opus_out,
                ) {
                    Ok(len) if len > 0 => {
                        if opus_tx_clone
                            .blocking_send(OpusFrame {
                                data: opus_out[..len].to_vec(),
                                samples: OPUS_FRAME_SAMPLES as u32,
                            })
                            .is_err()
                        {
                            return Ok(());
                        }
                    }
                    _ => {}
                }
                pcm_48k.drain(..OPUS_STEREO_SAMPLES);
            }
        }

        // Flush final partial frame if any
        if !cancel_demux.load(Ordering::Relaxed) && !pcm_48k.is_empty() {
            pcm_48k.resize(OPUS_STEREO_SAMPLES, 0.0);
            if let Ok(len) = encoder.encode(
                &pcm_48k[..OPUS_STEREO_SAMPLES],
                OPUS_FRAME_SAMPLES,
                &mut opus_out,
            ) {
                if len > 0 {
                    let _ = opus_tx_clone.blocking_send(OpusFrame {
                        data: opus_out[..len].to_vec(),
                        samples: OPUS_FRAME_SAMPLES as u32,
                    });
                }
            }
        }

        Ok(())
    })
    .await
    .map_err(|e| format!("Demux/transcode task error: {e}"))?;

    cancel_flag.store(true, Ordering::Relaxed);
    download_task.abort();
    demux_res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    #[ignore]
    async fn smoke_stream_from_env() {
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
        let url = std::env::var("TEST_STREAM_URL").expect("set TEST_STREAM_URL");
        let ext = std::env::var("TEST_STREAM_EXT").unwrap_or_else(|_| "mp4".to_string());
        let ua = std::env::var("TEST_STREAM_UA").ok();
        let http = Client::builder().build().unwrap();
        let track = Track {
            title: "Test".into(),
            author: "Test".into(),
            thumbnail: None,
            webpage_url: url.clone(),
            stream_url: url,
            lazy_query: None,
            ext,
            duration_secs: None,
            requested_by: "test".into(),
            requested_by_id: None,
            user_agent: ua,
        };
        let (tx, mut rx) = mpsc::channel(64);
        let cancel = Arc::new(AtomicBool::new(false));
        let c2 = Arc::clone(&cancel);
        let handle = tokio::spawn(async move { stream_track_opus(&http, &track, &tx, c2).await });
        let mut count = 0usize;
        let mut total_bytes = 0usize;
        while let Ok(Some(frame)) = timeout(Duration::from_secs(15), rx.recv()).await {
            count += 1;
            total_bytes += frame.data.len();
            if count >= 25 {
                cancel.store(true, Ordering::Relaxed);
                break;
            }
        }
        let res = handle.await.unwrap();
        println!("OPUS_FRAMES={count} TOTAL_BYTES={total_bytes} RES={res:?}");
        assert!(count >= 25, "expected >=25 opus frames, got {count}, res={res:?}");
    }
}
