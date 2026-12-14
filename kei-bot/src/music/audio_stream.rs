use std::{
    io::{self, Read, Seek, SeekFrom},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc as std_mpsc, Arc, Mutex,
    },
    time::Duration,
};

use reqwest::Client;
use symphonia::core::{
    codecs::CODEC_TYPE_OPUS,
    errors::Error as SymphoniaError,
    formats::FormatOptions,
    io::{MediaSource, MediaSourceStream},
    meta::MetadataOptions,
    probe::Hint,
};
use tokio::{sync::mpsc, time::timeout};

use crate::state::{OpusFrame, Track};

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
