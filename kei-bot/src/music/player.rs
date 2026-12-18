use std::{
    collections::VecDeque,
    sync::{atomic::Ordering, Arc},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use reqwest::Client;
use tokio::sync::{mpsc, watch};

use crate::{
    discord::ui_embeds::{sync_music_panel, sync_music_panel_with_card},
    music::{lavalink, ResolvedInput},
    state::{AppState, BotCommand, LavalinkEvent, MusicCommand, Track, VoiceStatus},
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
    mut music_rx: mpsc::UnboundedReceiver<MusicCommand>,
    mut lavalink_event_rx: mpsc::UnboundedReceiver<LavalinkEvent>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    tokio::spawn(async move {
        let mut was_muted_before_music: Option<bool> = None;
        let mut last_played_track: Option<Track> = None;
        let mut autoplay_failures: u8 = 0;
        let mut idle_panel_synced = false;
        let mut last_reconnect_at: Option<tokio::time::Instant> = None;

        loop {
            if *shutdown_rx.borrow() {
                break;
            }

            let has_queued = state
                .music_queue
                .read()
                .map(|q| !q.is_empty())
                .unwrap_or(false);
            let next_track = if state.is_paused() && has_queued {
                None
            } else {
                state
                    .music_queue
                    .write()
                    .ok()
                    .and_then(|mut q| q.pop_front())
            };

            let Some(mut track) = next_track else {
                // AutoPlay: queue empty + autoplay enabled + we have a previous track
                if state.is_autoplay() && !state.is_paused() && autoplay_failures < 3 {
                    if let Some(prev) = last_played_track.clone() {
                        let base = if !prev.author.is_empty()
                            && !prev.author.eq_ignore_ascii_case("Unknown Artist")
                        {
                            format!("{} {} official audio", prev.author, prev.title)
                        } else {
                            format!("{} mix", prev.title)
                        };
                        state.log(format!("[Music] AutoPlay mencari lagu berikutnya: {base}"));
                        match lavalink::load_tracks(
                            &http,
                            &state,
                            &base,
                            "AutoPlay".to_string(),
                            None,
                        )
                        .await
                        {
                            Ok(resolved) => {
                                let candidate = match resolved {
                                    ResolvedInput::Single(t) => Some(t).filter(|auto_track| {
                                        auto_track.webpage_url != prev.webpage_url
                                            && auto_track.title != prev.title
                                    }),
                                    ResolvedInput::Playlist { tracks, .. } => tracks
                                        .into_iter()
                                        .find(|auto_track| {
                                            auto_track.webpage_url != prev.webpage_url
                                                && auto_track.title != prev.title
                                        }),
                                };
                                if let Some(auto_track) = candidate {
                                    if let Ok(mut q) = state.music_queue.write() {
                                        q.push_back(auto_track);
                                    }
                                    continue;
                                }
                                autoplay_failures = autoplay_failures.saturating_add(1);
                            }
                            Err(_) => {
                                autoplay_failures = autoplay_failures.saturating_add(1);
                            }
                        }
                    }
                }

                if let Some(prev_muted) = was_muted_before_music.take() {
                    if prev_muted {
                        state.send_cmd(BotCommand::SetMute(true));
                    }
                }
                if let Ok(mut np) = state.now_playing.write() {
                    *np = None;
                }
                state.reset_track_position();
                if !has_queued {
                    state.music_paused.store(false, Ordering::Relaxed);
                }
                if !idle_panel_synced {
                    idle_panel_synced = true;
                    sync_music_panel(&http, &state).await;
                }

                tokio::select! {
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    _ = tokio::time::sleep(Duration::from_secs(1)), if has_queued => {
                        // Recheck queue once pending unpause/SetTarget completes
                    }
                    _ = lavalink_event_rx.recv() => {
                        // Drain idle events
                    }
                    cmd = music_rx.recv() => {
                        idle_panel_synced = false;
                        match cmd {
                            Some(MusicCommand::Enqueue(t)) => {
                                if let Ok(mut q) = state.music_queue.write() {
                                    q.push_back(t);
                                }
                                sync_music_panel(&http, &state).await;
                            }
                            Some(MusicCommand::RemoveAt(idx)) => {
                                if let Ok(mut q) = state.music_queue.write() {
                                    if idx < q.len() {
                                        if let Some(removed) = q.remove(idx) {
                                            state.log(format!("[Music] Removed from queue: {}", removed.title));
                                        }
                                    }
                                }
                                sync_music_panel(&http, &state).await;
                            }
                            Some(MusicCommand::JumpTo(idx)) => {
                                if let Ok(mut q) = state.music_queue.write() {
                                    if idx < q.len() {
                                        if let Some(target) = q.remove(idx) {
                                            state.log(format!("[Music] Jumping to queued track: {}", target.title));
                                            q.push_front(target);
                                        }
                                    }
                                }
                            }
                            Some(MusicCommand::Back) => {
                                if let Some(prev) = state.pop_history() {
                                    if let Ok(mut q) = state.music_queue.write() {
                                        q.push_front(prev);
                                    }
                                    sync_music_panel(&http, &state).await;
                                }
                            }
                            Some(MusicCommand::Shuffle) => {
                                if let Ok(mut q) = state.music_queue.write() {
                                    shuffle_queue(&mut q);
                                }
                                sync_music_panel(&http, &state).await;
                            }
                            Some(MusicCommand::CycleLoop) => {
                                let mode = state.cycle_loop_mode();
                                state.log(format!("[Music] Loop mode: {}", state.loop_mode_label()));
                                let _ = mode;
                                sync_music_panel(&http, &state).await;
                            }
                            Some(MusicCommand::SetLoop(mode)) => {
                                state.set_loop_mode(mode);
                                state.log(format!("[Music] Loop mode: {}", state.loop_mode_label()));
                                sync_music_panel(&http, &state).await;
                            }
                            Some(MusicCommand::ToggleAutoplay) => {
                                let on = state.toggle_autoplay();
                                state.log(format!("[Music] AutoPlay: {}", if on { "ON" } else { "OFF" }));
                                sync_music_panel(&http, &state).await;
                            }
                            Some(MusicCommand::SetAutoplay(enabled)) => {
                                let on = state.set_autoplay(enabled);
                                state.log(format!("[Music] AutoPlay: {}", if on { "ON" } else { "OFF" }));
                                sync_music_panel(&http, &state).await;
                            }
                            Some(MusicCommand::VolumeDown) => {
                                let vol = state.adjust_volume(-10);
                                if let Some(gid) = state.guild_id() {
                                    let _ = lavalink::set_volume(&http, &state, gid, vol).await;
                                }
                                sync_music_panel(&http, &state).await;
                            }
                            Some(MusicCommand::VolumeUp) => {
                                let vol = state.adjust_volume(10);
                                if let Some(gid) = state.guild_id() {
                                    let _ = lavalink::set_volume(&http, &state, gid, vol).await;
                                }
                                sync_music_panel(&http, &state).await;
                            }
                            Some(MusicCommand::SetVolume(vol)) => {
                                let v = state.set_volume_percent(vol);
                                if let Some(gid) = state.guild_id() {
                                    let _ = lavalink::set_volume(&http, &state, gid, v).await;
                                }
                                sync_music_panel(&http, &state).await;
                            }
                            Some(MusicCommand::SetFilter(preset)) => {
                                let norm = state.set_audio_filter(&preset);
                                if let Some(gid) = state.guild_id() {
                                    let _ = lavalink::set_filters(&http, &state, gid, &norm).await;
                                }
                                state.log(format!("[Music] Audio filter: {norm}"));
                                sync_music_panel(&http, &state).await;
                            }
                            Some(MusicCommand::Stop) => {
                                if let Ok(mut q) = state.music_queue.write() {
                                    q.clear();
                                }
                                state.reset_track_position();
                                if let Some(gid) = state.guild_id() {
                                    let _ = lavalink::stop_player(&http, &state, gid).await;
                                }
                                sync_music_panel(&http, &state).await;
                            }
                            Some(MusicCommand::Skip)
                            | Some(MusicCommand::TogglePause)
                            | Some(MusicCommand::Seek(_))
                            | Some(MusicCommand::SeekRelative(_)) => {}
                            None => break,
                        }
                    }
                }
                continue;
            };

            if *shutdown_rx.borrow() {
                break;
            }
            if state.is_paused() {
                if let Ok(mut q) = state.music_queue.write() {
                    q.push_front(track);
                }
                continue;
            }

            // Lazy-resolve tracks without an encoded payload (e.g. Spotify embed fallback or saved playlists)
            if track.encoded.is_none() {
                if let Some(ref lq) = track.lazy_query.clone() {
                    if let Ok(mut np) = state.now_playing.write() {
                        *np = Some(track.clone());
                    }
                    sync_music_panel(&http, &state).await;
                    state.log(format!("[Music] Resolving track: {}", track.title));
                    match crate::music::resolve_input(
                        &http,
                        &state,
                        lq,
                        track.requested_by.clone(),
                        track.requested_by_id,
                    )
                    .await
                    {
                        Ok(ResolvedInput::Single(resolved)) => {
                            track.encoded = resolved.encoded;
                            if track.thumbnail.is_none() {
                                track.thumbnail = resolved.thumbnail;
                            }
                            if track.duration_secs.is_none() {
                                track.duration_secs = resolved.duration_secs;
                            }
                        }
                        Ok(ResolvedInput::Playlist { mut tracks, .. }) => {
                            if let Some(resolved) = tracks.drain(..).next() {
                                track.encoded = resolved.encoded;
                                if track.thumbnail.is_none() {
                                    track.thumbnail = resolved.thumbnail;
                                }
                                if track.duration_secs.is_none() {
                                    track.duration_secs = resolved.duration_secs;
                                }
                            }
                        }
                        Err(err) => {
                            state.log_err(format!(
                                "[Music] Gagal memuat '{}': {err}",
                                track.title
                            ));
                            autoplay_failures = autoplay_failures.saturating_add(1);
                            continue;
                        }
                    }
                }
            }

            if *shutdown_rx.borrow() {
                break;
            }
            if state.is_paused() {
                if let Ok(mut q) = state.music_queue.write() {
                    q.push_front(track);
                }
                continue;
            }

            let Some(encoded) = track.encoded.clone() else {
                state.log_err(format!(
                    "[Music] Track '{}' tidak memiliki payload Lavalink.",
                    track.title
                ));
                autoplay_failures = autoplay_failures.saturating_add(1);
                continue;
            };

            // Auto-unmute while playing music (wait briefly so Discord processes OP 4 before first audio frame)
            if was_muted_before_music.is_none() {
                let prev = state.is_muted();
                was_muted_before_music = Some(prev);
                if prev {
                    state.send_cmd(BotCommand::SetMute(false));
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
            }

            // Wait briefly for target guild_id and voice credentials to reach Lavalink
            let was_already_connected = state.is_lavalink_voice_connected();
            let mut guild_id_opt = state.guild_id();
            for _ in 0..24 {
                if state.is_paused() || *shutdown_rx.borrow() {
                    break;
                }
                if guild_id_opt.is_some()
                    && state.active_lavalink().is_some()
                    && state.is_lavalink_voice_connected()
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
                guild_id_opt = state.guild_id();
            }

            if *shutdown_rx.borrow() {
                break;
            }
            if state.is_paused() {
                if let Ok(mut q) = state.music_queue.write() {
                    q.push_front(track);
                }
                continue;
            }

            if !state.is_lavalink_voice_connected() && state.target().is_some() {
                if let Ok(mut q) = state.music_queue.write() {
                    q.push_front(track);
                }
                let can_reconnect = !matches!(state.get_status(), VoiceStatus::Connecting)
                    && last_reconnect_at
                        .is_none_or(|t| t.elapsed() >= Duration::from_secs(15));
                if can_reconnect {
                    last_reconnect_at = Some(tokio::time::Instant::now());
                    state.log_err("[Music] Voice Lavalink belum siap, menyambung ulang...");
                    state.send_cmd(BotCommand::JoinOrReconnect);
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
                continue;
            }
            last_reconnect_at = None;

            if !was_already_connected && state.is_lavalink_voice_connected() {
                tokio::time::sleep(Duration::from_millis(450)).await;
            }

            let Some(guild_id) = guild_id_opt else {
                state.log_err("[Music] Tidak ada voice channel aktif untuk memutar musik.");
                autoplay_failures = autoplay_failures.saturating_add(1);
                continue;
            };

            state.music_paused.store(false, Ordering::Relaxed);
            state.set_track_position(0);
            if let Ok(mut np) = state.now_playing.write() {
                *np = Some(track.clone());
            }
            state.log(format!(
                "[Music] Now playing via Lavalink: {} ({})",
                track.title, track.requested_by
            ));

            // Drain any stale events before starting new track
            while lavalink_event_rx.try_recv().is_ok() {}

            let volume = state.volume_percent();
            if let Err(err) = lavalink::play_track(&http, &state, guild_id, &encoded, volume).await
            {
                state.log_err(format!("[Music] Lavalink play error: {err}"));
                autoplay_failures = autoplay_failures.saturating_add(1);
                continue;
            }
            idle_panel_synced = false;
            autoplay_failures = 0;
            {
                let http_c = http.clone();
                let st_c = Arc::clone(&state);
                tokio::spawn(async move {
                    sync_music_panel_with_card(&http_c, &st_c).await;
                });
            }

            let mut stopped = false;
            let mut skipped = false;
            let mut went_back = false;
            let mut track_failed = false;
            let mut node_disconnected = false;
            let mut track_started = false;
            let mut exception_seen_at: Option<tokio::time::Instant> = None;
            let mut active_playback_elapsed = Duration::ZERO;
            let mut active_since: Option<tokio::time::Instant> = Some(tokio::time::Instant::now());
            let mut watchdog_tick = tokio::time::interval(Duration::from_secs(1));
            watchdog_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

            loop {
                let exception_timeout = async {
                    if let Some(at) = exception_seen_at {
                        tokio::time::sleep_until(at + Duration::from_millis(1500)).await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                };
                tokio::select! {
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            let _ = lavalink::stop_player(&http, &state, guild_id).await;
                            stopped = true;
                            break;
                        }
                    }
                    _ = exception_timeout => {
                        break;
                    }
                    _ = watchdog_tick.tick() => {
                        let cur_pos_ms = state.current_position_ms();
                        if cur_pos_ms > 0 {
                            track_started = true;
                        }
                        if !state.is_music_paused() {
                            let active_now = active_playback_elapsed
                                + active_since.map(|t| t.elapsed()).unwrap_or(Duration::ZERO);
                            if !track_started && active_now >= Duration::from_secs(12) {
                                state.log_err(format!(
                                    "[Music] Watchdog: '{}' tidak kunjung mulai dalam 12s, mencoba fallback/lanjut antrean...",
                                    track.title
                                ));
                                track_failed = true;
                                let _ = lavalink::stop_player(&http, &state, guild_id).await;
                                break;
                            }
                            if let Some(dur_secs) = track.duration_secs {
                                if dur_secs > 0 {
                                    let rate = match state.audio_filter().as_str() {
                                        "slowed" => 0.85,
                                        "vaporwave" => 0.80,
                                        "nightcore" => 1.25,
                                        _ => 1.0,
                                    };
                                    let effective_secs = ((dur_secs as f64) / rate).ceil() as u64;
                                    if active_now >= Duration::from_secs(effective_secs.saturating_add(15)) {
                                        state.log(format!(
                                            "[Music] Watchdog: '{}' selesai melewati durasi tanpa TrackEndEvent, lanjut antrean...",
                                            track.title
                                        ));
                                        let _ = lavalink::stop_player(&http, &state, guild_id).await;
                                        break;
                                    }
                                }
                            }
                        }
                    }
                    ev = lavalink_event_rx.recv() => {
                        match ev {
                            Some(LavalinkEvent::TrackStart { encoded: ev_enc }) => {
                                if ev_enc.as_deref().is_some_and(|e| e != encoded) {
                                    continue;
                                }
                                track_started = true;
                                active_playback_elapsed = Duration::ZERO;
                                active_since = if state.is_music_paused() {
                                    None
                                } else {
                                    Some(tokio::time::Instant::now())
                                };
                                state.set_track_position(0);
                                let http_c = http.clone();
                                let st_c = Arc::clone(&state);
                                tokio::spawn(async move {
                                    sync_music_panel(&http_c, &st_c).await;
                                });
                            }
                            Some(LavalinkEvent::TrackEnd { reason, encoded: ev_enc }) => {
                                if ev_enc.as_deref().is_some_and(|e| e != encoded) {
                                    continue;
                                }
                                if reason == "replaced" {
                                    // Replaced by a new track call, ignore
                                    continue;
                                }
                                if reason == "loadFailed" {
                                    track_failed = true;
                                    state.log_err(format!(
                                        "[Music] Lavalink gagal memuat stream untuk '{}'.",
                                        track.title
                                    ));
                                }
                                break;
                            }
                            Some(LavalinkEvent::TrackException { message }) => {
                                track_failed = true;
                                state.log_err(format!("[Music] Track error: {message}"));
                                // Wait briefly for paired TrackEndEvent so it doesn't abort the next track
                                exception_seen_at = Some(tokio::time::Instant::now());
                            }
                            Some(LavalinkEvent::TrackStuck) => {
                                track_failed = true;
                                let _ = lavalink::stop_player(&http, &state, guild_id).await;
                                break;
                            }
                            Some(LavalinkEvent::VoiceLost) => {
                                node_disconnected = true;
                                state.log_err("[Music] Koneksi voice terputus di tengah lagu, menyambung ulang...");
                                break;
                            }
                            Some(LavalinkEvent::NodeDisconnected) => {
                                node_disconnected = true;
                                state.log_err("[Music] Lavalink node disconnected mid-track, menunggu failover...");
                                break;
                            }
                            None => break,
                        }
                    }
                    cmd = music_rx.recv() => {
                        match cmd {
                            Some(MusicCommand::Enqueue(t)) => {
                                if let Ok(mut q) = state.music_queue.write() {
                                    q.push_back(t);
                                }
                                sync_music_panel(&http, &state).await;
                            }
                            Some(MusicCommand::RemoveAt(idx)) => {
                                if let Ok(mut q) = state.music_queue.write() {
                                    if idx < q.len() {
                                        if let Some(removed) = q.remove(idx) {
                                            state.log(format!("[Music] Removed from queue: {}", removed.title));
                                        }
                                    }
                                }
                                sync_music_panel(&http, &state).await;
                            }
                            Some(MusicCommand::JumpTo(idx)) => {
                                let jumped = state
                                    .music_queue
                                    .write()
                                    .ok()
                                    .and_then(|mut q| {
                                        if idx < q.len() {
                                            q.remove(idx).map(|target| {
                                                let title = target.title.clone();
                                                q.push_front(target);
                                                title
                                            })
                                        } else {
                                            None
                                        }
                                    });
                                if let Some(title) = jumped {
                                    state.log(format!("[Music] Jumping to queued track: {title}"));
                                    skipped = true;
                                    let _ = lavalink::stop_player(&http, &state, guild_id).await;
                                    break;
                                }
                            }
                            Some(MusicCommand::Skip) => {
                                state.log("[Music] Skipping current track.");
                                skipped = true;
                                let _ = lavalink::stop_player(&http, &state, guild_id).await;
                                break;
                            }
                            Some(MusicCommand::Back) => {
                                if let Some(prev) = state.pop_history() {
                                    state.log(format!("[Music] Going back to: {}", prev.title));
                                    if let Ok(mut q) = state.music_queue.write() {
                                        q.push_front(track.clone());
                                        q.push_front(prev);
                                    }
                                    went_back = true;
                                    let _ = lavalink::stop_player(&http, &state, guild_id).await;
                                    break;
                                } else {
                                    // Restart current track
                                    state.log("[Music] Restarting current track.");
                                    if let Ok(mut q) = state.music_queue.write() {
                                        q.push_front(track.clone());
                                    }
                                    went_back = true;
                                    let _ = lavalink::stop_player(&http, &state, guild_id).await;
                                    break;
                                }
                            }
                            Some(MusicCommand::Stop) => {
                                state.log("[Music] Stopping playback and clearing queue.");
                                stopped = true;
                                if let Ok(mut q) = state.music_queue.write() {
                                    q.clear();
                                }
                                let _ = lavalink::stop_player(&http, &state, guild_id).await;
                                break;
                            }
                            Some(MusicCommand::TogglePause) => {
                                let frozen_pos = state.current_position_ms();
                                let now_paused = !state.music_paused.load(Ordering::Relaxed);
                                state.music_paused.store(now_paused, Ordering::Relaxed);
                                state.set_track_position(frozen_pos);
                                if now_paused {
                                    if let Some(started) = active_since.take() {
                                        active_playback_elapsed += started.elapsed();
                                    }
                                } else if active_since.is_none() {
                                    active_since = Some(tokio::time::Instant::now());
                                }
                                let _ = lavalink::set_paused(&http, &state, guild_id, now_paused).await;
                                state.log(format!(
                                    "[Music] {}.",
                                    if now_paused { "Paused" } else { "Resumed" }
                                ));
                                sync_music_panel(&http, &state).await;
                            }
                            Some(MusicCommand::VolumeDown) => {
                                let vol = state.adjust_volume(-10);
                                let _ = lavalink::set_volume(&http, &state, guild_id, vol).await;
                                state.log(format!("[Music] Volume: {vol}%"));
                                sync_music_panel(&http, &state).await;
                            }
                            Some(MusicCommand::VolumeUp) => {
                                let vol = state.adjust_volume(10);
                                let _ = lavalink::set_volume(&http, &state, guild_id, vol).await;
                                state.log(format!("[Music] Volume: {vol}%"));
                                sync_music_panel(&http, &state).await;
                            }
                            Some(MusicCommand::SetVolume(vol)) => {
                                let v = state.set_volume_percent(vol);
                                let _ = lavalink::set_volume(&http, &state, guild_id, v).await;
                                state.log(format!("[Music] Volume: {v}%"));
                                sync_music_panel(&http, &state).await;
                            }
                            Some(MusicCommand::SetFilter(preset)) => {
                                let prev = state.audio_filter();
                                let norm = state.set_audio_filter(&preset);
                                if let Err(err) = lavalink::set_filters(&http, &state, guild_id, &norm).await {
                                    state.set_audio_filter(&prev);
                                    state.log_err(format!("[Music] Filter error: {err}"));
                                } else {
                                    state.log(format!("[Music] Audio filter: {norm}"));
                                }
                                sync_music_panel(&http, &state).await;
                            }
                            Some(MusicCommand::Seek(target_ms)) => {
                                let max_ms = track
                                    .duration_secs
                                    .map(|s| s.saturating_mul(1000))
                                    .unwrap_or(u64::MAX);
                                let clamped = target_ms.min(max_ms.saturating_sub(500));
                                if lavalink::seek_player(&http, &state, guild_id, clamped).await.is_ok() {
                                    state.set_track_position(clamped);
                                    active_playback_elapsed = Duration::from_millis(clamped);
                                    active_since = if state.is_music_paused() {
                                        None
                                    } else {
                                        Some(tokio::time::Instant::now())
                                    };
                                    state.log(format!("[Music] Seeked to {}s.", clamped / 1000));
                                    sync_music_panel(&http, &state).await;
                                }
                            }
                            Some(MusicCommand::SeekRelative(delta_ms)) => {
                                let cur = state.current_position_ms() as i64;
                                let max_ms = track
                                    .duration_secs
                                    .map(|s| s.saturating_mul(1000).min(i64::MAX as u64) as i64)
                                    .unwrap_or(i64::MAX);
                                let next = cur
                                    .saturating_add(delta_ms)
                                    .clamp(0, max_ms.saturating_sub(500).max(0))
                                    as u64;
                                if lavalink::seek_player(&http, &state, guild_id, next).await.is_ok() {
                                    state.set_track_position(next);
                                    active_playback_elapsed = Duration::from_millis(next);
                                    active_since = if state.is_music_paused() {
                                        None
                                    } else {
                                        Some(tokio::time::Instant::now())
                                    };
                                    state.log(format!("[Music] Seeked to {}s.", next / 1000));
                                    sync_music_panel(&http, &state).await;
                                }
                            }
                            Some(MusicCommand::Shuffle) => {
                                if let Ok(mut q) = state.music_queue.write() {
                                    shuffle_queue(&mut q);
                                }
                                state.log("[Music] Queue shuffled.");
                                sync_music_panel(&http, &state).await;
                            }
                            Some(MusicCommand::CycleLoop) => {
                                state.cycle_loop_mode();
                                state.log(format!("[Music] Loop mode: {}", state.loop_mode_label()));
                                sync_music_panel(&http, &state).await;
                            }
                            Some(MusicCommand::SetLoop(mode)) => {
                                state.set_loop_mode(mode);
                                state.log(format!("[Music] Loop mode: {}", state.loop_mode_label()));
                                sync_music_panel(&http, &state).await;
                            }
                            Some(MusicCommand::ToggleAutoplay) => {
                                let on = state.toggle_autoplay();
                                state.log(format!("[Music] AutoPlay: {}", if on { "ON" } else { "OFF" }));
                                sync_music_panel(&http, &state).await;
                            }
                            Some(MusicCommand::SetAutoplay(enabled)) => {
                                let on = state.set_autoplay(enabled);
                                state.log(format!("[Music] AutoPlay: {}", if on { "ON" } else { "OFF" }));
                                sync_music_panel(&http, &state).await;
                            }
                            None => {
                                stopped = true;
                                break;
                            }
                        }
                    }
                }
            }

            if node_disconnected && !stopped && !state.is_paused() {
                if let Ok(mut q) = state.music_queue.write() {
                    q.push_front(track);
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
                continue;
            }

            if track_failed
                && !stopped
                && !skipped
                && !went_back
                && !track.webpage_url.contains("soundcloud.com")
                && !track.webpage_url.contains("deezer.com")
            {
                state.log(format!(
                    "[Music] Stream gagal untuk '{}', mencoba fallback SoundCloud/Deezer...",
                    track.title
                ));
                if let Some(alt) = lavalink::search_alternative_source(
                    &http,
                    &state,
                    &track.title,
                    track.requested_by.clone(),
                    track.requested_by_id,
                )
                .await
                {
                    state.log(format!("[Music] Fallback ketemu: {}", alt.title));
                    if let Ok(mut q) = state.music_queue.write() {
                        q.push_front(alt);
                    }
                    continue;
                }
            }

            if !went_back && !track_failed {
                state.push_history(track.clone());
                last_played_track = Some(track.clone());
            }

            if !stopped && !went_back && !track_failed {
                let loop_mode = state.loop_mode();
                if loop_mode == 1 && !skipped {
                    if let Ok(mut q) = state.music_queue.write() {
                        q.push_front(track);
                    }
                } else if loop_mode == 2 {
                    if let Ok(mut q) = state.music_queue.write() {
                        q.push_back(track);
                    }
                }
            }
            if stopped {
                last_played_track = None;
            }
        }
    });
}
