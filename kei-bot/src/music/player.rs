use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{SystemTime, UNIX_EPOCH},
};

use reqwest::Client;
use tokio::sync::{mpsc, watch};

use crate::{
    discord::ui_embeds::sync_music_panel,
    music::{
        audio_stream::stream_track_opus,
        youtube::{cleanup_local_ytdlp, resolve_ytdlp_track},
    },
    state::{AppState, BotCommand, MusicCommand, OpusFrame, Track},
};

fn shuffle_queue(queue: &mut VecDeque<Track>) {
    let len = queue.len();
    if len <= 1 {
        return;
    }
    let mut seed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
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
                        sync_music_panel(&http_c, &st_c).await;

                        if let Err(err) =
                            stream_track_opus(&http_c, &track, &opus_tx_c, Arc::clone(&cancel))
                                .await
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
                                    let ap_track = Track {
                                        title: format!("AutoPlay ({})", for_autoplay.author),
                                        author: for_autoplay.author.clone(),
                                        thumbnail: None,
                                        webpage_url: for_autoplay.webpage_url.clone(),
                                        stream_url: String::new(),
                                        lazy_query: Some(format!("{} songs mix", for_autoplay.author)),
                                        ext: "webm".to_string(),
                                        duration_secs: None,
                                        requested_by: "AutoPlay".to_string(),
                                        requested_by_id: None,
                                        user_agent: None,
                                    };
                                    if let Ok(mut q) = state.music_queue.write() {
                                        q.push_back(ap_track);
                                    }
                                    state.log(format!(
                                        "[Music] AutoPlay queued related track for '{}'",
                                        for_autoplay.author
                                    ));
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
                        sync_music_panel(&http, &state).await;
                    }
                }

                Some(cmd) = music_rx.recv() => {
                    match cmd {
                        MusicCommand::Enqueue(track) => {
                            if let Ok(mut q) = state.music_queue.write() {
                                q.push_back(track);
                            }
                            if state.current_track().is_some() {
                                sync_music_panel(&http, &state).await;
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
                            let queue_empty = state
                                .music_queue
                                .read()
                                .map(|q| q.is_empty())
                                .unwrap_or(true);
                            if queue_empty {
                                sync_music_panel(&http, &state).await;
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
                            sync_music_panel(&http, &state).await;
                        }
                        MusicCommand::TogglePause => {
                            let new_val = !state.is_music_paused();
                            state.music_paused.store(new_val, Ordering::Relaxed);
                            state.log(if new_val {
                                "[Music] Playback paused."
                            } else {
                                "[Music] Playback resumed."
                            });
                            sync_music_panel(&http, &state).await;
                        }
                        MusicCommand::Shuffle => {
                            if let Ok(mut q) = state.music_queue.write() {
                                shuffle_queue(&mut q);
                            }
                            state.log("[Music] Queue shuffled.");
                            sync_music_panel(&http, &state).await;
                        }
                        MusicCommand::CycleLoop => {
                            let next = (state.loop_mode() + 1) % 3;
                            state.loop_mode.store(next, Ordering::Relaxed);
                            state.log(format!("[Music] Loop mode: {}", state.loop_mode_label()));
                            sync_music_panel(&http, &state).await;
                        }
                        MusicCommand::ToggleAutoplay => {
                            let next = !state.is_autoplay();
                            state.autoplay.store(next, Ordering::Relaxed);
                            state.log(format!(
                                "[Music] AutoPlay: {}",
                                if next { "ON" } else { "OFF" }
                            ));
                            sync_music_panel(&http, &state).await;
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
