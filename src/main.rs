use std::{
    env,
    process,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use serenity::{
    async_trait,
    model::{
        gateway::Ready,
        id::{ChannelId, GuildId, UserId},
        voice::VoiceState,
    },
    prelude::*,
};
use songbird::{
    CoreEvent, Event, EventContext, EventHandler as VoiceEventHandler, SerenityInit,
};
use tokio::sync::{Mutex, Notify};

#[derive(Clone)]
struct Config {
    token: String,
    guild_id: GuildId,
    voice_channel_id: ChannelId,
    self_mute: bool,
    self_deaf: bool,
}

fn parse_bool_env(name: &str, default: bool) -> bool {
    match env::var(name) {
        Ok(val) => match val.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" | "y" => true,
            "false" | "0" | "no" | "n" => false,
            _ => default,
        },
        Err(_) => default,
    }
}

fn load_config() -> Result<Config, String> {
    let token = env::var("DISCORD_TOKEN")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "DISCORD_TOKEN is missing".to_string())?;

    let guild_raw = env::var("GUILD_ID")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "GUILD_ID is missing".to_string())?;
    let guild_num: u64 = guild_raw
        .parse()
        .map_err(|_| format!("GUILD_ID '{guild_raw}' must be a valid integer ID"))?;

    let channel_raw = env::var("VOICE_CHANNEL_ID")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "VOICE_CHANNEL_ID is missing".to_string())?;
    let channel_num: u64 = channel_raw
        .parse()
        .map_err(|_| format!("VOICE_CHANNEL_ID '{channel_raw}' must be a valid integer ID"))?;

    Ok(Config {
        token,
        guild_id: GuildId::new(guild_num),
        voice_channel_id: ChannelId::new(channel_num),
        self_mute: parse_bool_env("SELF_MUTE", true),
        self_deaf: parse_bool_env("SELF_DEAF", true),
    })
}

struct VoiceStateCoordinator {
    config: Config,
    bot_id: OnceLock<UserId>,
    shutting_down: AtomicBool,
    join_lock: Mutex<()>,
    reconnect_notify: Notify,
    worker_started: AtomicBool,
}

impl VoiceStateCoordinator {
    fn new(config: Config) -> Self {
        Self {
            config,
            bot_id: OnceLock::new(),
            shutting_down: AtomicBool::new(false),
            join_lock: Mutex::new(()),
            reconnect_notify: Notify::new(),
            worker_started: AtomicBool::new(false),
        }
    }

    fn request_reconnect(&self, reason: &str) {
        if !self.shutting_down.load(Ordering::SeqCst) {
            eprintln!("[Voice] {reason}. Scheduling reconnect...");
            self.reconnect_notify.notify_one();
        }
    }

    fn start_worker(self: &Arc<Self>, ctx: Context) {
        if self.worker_started.swap(true, Ordering::SeqCst) {
            self.reconnect_notify.notify_one();
            return;
        }

        let coord = Arc::clone(self);
        tokio::spawn(async move {
            let mut attempt: u32 = 0;

            loop {
                if coord.shutting_down.load(Ordering::SeqCst) {
                    break;
                }

                match coord.join_voice(&ctx).await {
                    Ok(()) => {
                        attempt = 0;
                        println!(
                            "[Voice] Connected and staying always-on in channel {}.",
                            coord.config.voice_channel_id
                        );
                        coord.reconnect_notify.notified().await;
                        if !coord.shutting_down.load(Ordering::SeqCst) {
                            tokio::time::sleep(Duration::from_secs(2)).await;
                        }
                    }
                    Err(err) => {
                        eprintln!("[Voice] Failed to join voice channel: {err}");
                        let backoff_secs = (5u64.saturating_mul(1u64 << attempt.min(4))).min(60);
                        attempt = attempt.saturating_add(1);
                        eprintln!("[Voice] Retrying in {backoff_secs}s...");

                        tokio::select! {
                            _ = tokio::time::sleep(Duration::from_secs(backoff_secs)) => {}
                            _ = coord.reconnect_notify.notified() => {}
                        }
                    }
                }
            }
        });
    }

    async fn join_voice(self: &Arc<Self>, ctx: &Context) -> Result<(), String> {
        let _guard = self.join_lock.lock().await;
        if self.shutting_down.load(Ordering::SeqCst) {
            return Ok(());
        }

        let manager = songbird::get(ctx)
            .await
            .ok_or_else(|| "Songbird voice manager not initialized".to_string())?;

        println!(
            "[Voice] Joining channel {} in guild {}...",
            self.config.voice_channel_id, self.config.guild_id
        );

        let call_lock = manager
            .join(self.config.guild_id, self.config.voice_channel_id)
            .await
            .map_err(|e| format!("{e:?}"))?;

        let mut call = call_lock.lock().await;
        if let Err(e) = call.mute(self.config.self_mute).await {
            eprintln!("[Voice] Warning: failed to set mute state: {e:?}");
        }
        if let Err(e) = call.deafen(self.config.self_deaf).await {
            eprintln!("[Voice] Warning: failed to set deafen state: {e:?}");
        }

        call.remove_all_global_events();
        call.add_global_event(
            Event::Core(CoreEvent::DriverDisconnect),
            DriverDisconnectNotifier {
                coordinator: Arc::clone(self),
            },
        );

        Ok(())
    }
}

struct DriverDisconnectNotifier {
    coordinator: Arc<VoiceStateCoordinator>,
}

#[async_trait]
impl VoiceEventHandler for DriverDisconnectNotifier {
    async fn act(&self, ctx: &EventContext<'_>) -> Option<Event> {
        if let EventContext::DriverDisconnect(info) = ctx {
            self.coordinator
                .request_reconnect(&format!("Voice driver disconnected: {:?}", info.reason));
        }
        None
    }
}

struct Handler {
    coordinator: Arc<VoiceStateCoordinator>,
}

#[async_trait]
impl EventHandler for Handler {
    async fn ready(&self, ctx: Context, ready: Ready) {
        println!("[Bot] Logged in as {}", ready.user.name);
        let _ = self.coordinator.bot_id.set(ready.user.id);
        self.coordinator.start_worker(ctx);
    }

    async fn voice_state_update(&self, _ctx: Context, _old: Option<VoiceState>, new: VoiceState) {
        if self.coordinator.shutting_down.load(Ordering::SeqCst) {
            return;
        }
        if Some(new.user_id) != self.coordinator.bot_id.get().copied() {
            return;
        }
        if new.guild_id != Some(self.coordinator.config.guild_id) {
            return;
        }

        match new.channel_id {
            None => self
                .coordinator
                .request_reconnect("Bot was disconnected from voice"),
            Some(ch) if ch != self.coordinator.config.voice_channel_id => self
                .coordinator
                .request_reconnect("Bot was moved to another voice channel"),
            _ => {}
        }
    }
}

#[tokio::main]
async fn main() {
    dotenvy::dotenv().ok();

    let config = match load_config() {
        Ok(cfg) => cfg,
        Err(err) => {
            eprintln!("[Config Error] {err}");
            eprintln!("Copy .env.example to .env and fill in the required values.");
            process::exit(1);
        }
    };

    let token = config.token.clone();
    let guild_id = config.guild_id;
    let coordinator = Arc::new(VoiceStateCoordinator::new(config));

    let intents = GatewayIntents::GUILDS | GatewayIntents::GUILD_VOICE_STATES;

    let mut client = Client::builder(&token, intents)
        .event_handler(Handler {
            coordinator: Arc::clone(&coordinator),
        })
        .register_songbird()
        .await
        .expect("Failed to create Discord client");

    let shard_manager = Arc::clone(&client.shard_manager);

    let shutdown_coord = Arc::clone(&coordinator);
    let data_handle = Arc::clone(&client.data);
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            println!("\n[Bot] Received Ctrl+C, shutting down cleanly...");
            shutdown_coord.shutting_down.store(true, Ordering::SeqCst);
            shutdown_coord.reconnect_notify.notify_waiters();

            {
                let data = data_handle.read().await;
                if let Some(manager) = data.get::<songbird::SongbirdKey>() {
                    let _ = manager.remove(guild_id).await;
                }
            }

            shard_manager.shutdown_all().await;
        }
    });

    if let Err(err) = client.start().await {
        eprintln!("[Bot] Client error: {err:?}");
        process::exit(1);
    }
}
