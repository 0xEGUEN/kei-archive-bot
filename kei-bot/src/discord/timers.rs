use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use tokio::sync::watch;

use crate::state::{AppState, BotCommand, MusicCommand, SleepTimerAction};

const AUTO_LEAVE_EMPTY_SECS: u64 = 120;

pub fn spawn_background_timers(state: Arc<AppState>, mut shutdown_rx: watch::Receiver<bool>) {
    tokio::spawn(async move {
        let mut empty_since: Option<Instant> = None;
        let mut ticker = tokio::time::interval(Duration::from_secs(5));

        loop {
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
                _ = ticker.tick() => {
                    let now = Instant::now();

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

                    // 2. Auto-Leave when voice channel is empty (if enabled in /settings)
                    if state.auto_leave_empty() && !state.is_paused() {
                        if let Some((gid, ch)) = state.target() {
                            let humans = state.human_count_in_channel(gid, ch);
                            if humans == 0 {
                                let start = *empty_since.get_or_insert(now);
                                if now.duration_since(start).as_secs() >= AUTO_LEAVE_EMPTY_SECS {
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
