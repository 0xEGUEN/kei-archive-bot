use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use reqwest::Client;
use tokio::sync::watch;

use crate::{
    discord::ui_embeds::sync_music_panel,
    state::{AppState, BotCommand, MusicCommand, SleepTimerAction, VoiceStatus},
};

const AUTO_LEAVE_EMPTY_SECS: u64 = 120;

pub fn spawn_background_timers(
    state: Arc<AppState>,
    http: Client,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    tokio::spawn(async move {
        let mut empty_since: Option<(u64, u64, Instant)> = None;
        let mut ticker = tokio::time::interval(Duration::from_secs(5));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        loop {
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
                _ = ticker.tick() => {
                    let now = Instant::now();

                    // 0. Live progress bar sync on active Discord Music Panel
                    if state.music_panel_target().is_some()
                        && state.current_track().is_some()
                        && !state.is_music_paused()
                        && !state.is_paused()
                    {
                        let http_c = http.clone();
                        let st_c = Arc::clone(&state);
                        tokio::spawn(async move {
                            sync_music_panel(&http_c, &st_c).await;
                        });
                    }

                    // 1. Sleep Timer check
                    if let Some(timer) = state.get_sleep_timer() {
                        if now >= timer.expires_at {
                            state.clear_sleep_timer();
                            match timer.action {
                                SleepTimerAction::LeaveVoice => {
                                    state.log("[Timer] Sleep timer selesai -> keluar dari voice channel.");
                                    state.send_cmd(BotCommand::Leave(None));
                                }
                                SleepTimerAction::StopMusic => {
                                    state.log("[Timer] Sleep timer selesai -> menghentikan musik.");
                                    state.send_music(MusicCommand::Stop);
                                }
                            }
                        }
                    }

                    // 2. Auto-Leave when voice channel is empty (only while actually connected)
                    if state.auto_leave_empty()
                        && !state.is_paused()
                        && matches!(state.get_status(), VoiceStatus::Connected { .. })
                    {
                        if let Some((gid, ch)) = state.target() {
                            let humans = state.human_count_in_channel(gid, ch);
                            if humans == 0 {
                                let start = match empty_since {
                                    Some((eg, ec, st)) if eg == gid && ec == ch => st,
                                    _ => {
                                        empty_since = Some((gid, ch, now));
                                        now
                                    }
                                };
                                if now.saturating_duration_since(start).as_secs() >= AUTO_LEAVE_EMPTY_SECS {
                                    empty_since = None;
                                    state.log("[Voice] Channel kosong selama 2 menit (Auto-Leave aktif) -> keluar dari voice.");
                                    state.send_cmd(BotCommand::Leave(None));
                                }
                            } else {
                                empty_since = None;
                            }
                        } else {
                            empty_since = None;
                        }
                    } else {
                        empty_since = None;
                    }
                }
            }
        }
    });
}
