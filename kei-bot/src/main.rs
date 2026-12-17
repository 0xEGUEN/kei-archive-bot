mod admin_tools;
mod ai;
mod ai_actions;
mod ai_media;
mod antiphish;
mod config;
mod dashboard;
mod discord;
mod games;
mod media_search;
mod moderation_tools;
mod music;
mod state;
mod voice;

use std::{process, sync::Arc, time::Duration};

use tokio::sync::{mpsc, watch};

use config::load_config;
use state::{AppState, VoiceStatus};

async fn wait_for_shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut sigterm =
            signal(SignalKind::terminate()).expect("failed to install SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = sigterm.recv() => {}
        }
    }

    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    dotenvy::dotenv().ok();

    let config = match load_config() {
        Ok(cfg) => cfg,
        Err(err) => {
            eprintln!("[Config Error] {err}");
            eprintln!(
                "Copy .env.example to .env and fill in DISCORD_TOKEN (or set env vars in panel)."
            );
            process::exit(1);
        }
    };

    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
    let (music_tx, music_rx) = mpsc::unbounded_channel();
    let (lavalink_ev_tx, lavalink_ev_rx) = mpsc::unbounded_channel();
    let (_opus_tx, opus_rx) = mpsc::channel(4);
    let state = Arc::new(AppState::new(config, cmd_tx, music_tx, opus_rx));
    let http = discord::build_http_client();

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    dashboard::spawn_dashboard_server(Arc::clone(&state), http.clone(), shutdown_rx.clone());
    discord::spawn_background_timers(Arc::clone(&state), http.clone(), shutdown_rx.clone());
    music::spawn_lavalink_manager(
        Arc::clone(&state),
        http.clone(),
        lavalink_ev_tx,
        shutdown_rx.clone(),
    );
    music::spawn_music_player(
        Arc::clone(&state),
        http.clone(),
        music_rx,
        lavalink_ev_rx,
        shutdown_rx.clone(),
    );

    let shutdown_state = Arc::clone(&state);
    tokio::spawn(async move {
        wait_for_shutdown_signal().await;
        shutdown_state.log("[Bot] Shutdown signal received, leaving voice cleanly...");
        let _ = shutdown_tx.send(true);
    });

    let mut attempt: u32 = 0;
    loop {
        if *shutdown_rx.borrow() {
            break;
        }

        let session_start = std::time::Instant::now();
        match discord::run_gateway_session(
            Arc::clone(&state),
            http.clone(),
            &mut cmd_rx,
            shutdown_rx.clone(),
        )
        .await
        {
            Ok(()) => break,
            Err(err) => {
                if session_start.elapsed() >= Duration::from_secs(60) {
                    attempt = 0;
                }
                if !state.is_paused() && state.target().is_some() {
                    state.set_status(VoiceStatus::Disconnected {
                        reason: err.clone(),
                    });
                }
                state.log_err(format!("[Gateway] Disconnected: {err}"));
                let backoff = (5u64.saturating_mul(1u64 << attempt.min(4))).min(60);
                attempt = attempt.saturating_add(1);
                state.log(format!("[Gateway] Reconnecting in {backoff}s..."));

                let mut wait_rx = shutdown_rx.clone();
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(backoff)) => {}
                    _ = wait_rx.changed() => {
                        if *wait_rx.borrow() {
                            break;
                        }
                    }
                }
            }
        }
    }
}
