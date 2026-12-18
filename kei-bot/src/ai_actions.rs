use std::sync::Arc;

use reqwest::Client;
use serde_json::Value;

use crate::{
    admin_tools::format_filter_label,
    discord::{
        media_cmd::build_media_card,
        rest::{
            bulk_delete_messages, delete_discord_message, ensure_voice_for_play,
            fetch_channel_guild_id, fetch_recent_messages, open_dm_channel,
            send_chunked_text_checked,
        },
    },
    media_search::{self, CachedMediaSearch},
    music,
    state::{
        format_mm_ss, format_track_duration, parse_seek_input, AppState, BotCommand, MusicCommand,
        SleepTimerAction, VoiceStatus,
    },
};

const MAX_ACTIONS_PER_REPLY: usize = 3;

#[derive(Clone, Debug)]
pub struct AiActionContext {
    pub guild_id: Option<u64>,
    pub channel_id: u64,
    pub trigger_message_id: Option<u64>,
    pub reply_target_message_id: Option<u64>,
    pub reply_target_author_id: Option<u64>,
    pub user_id: Option<u64>,
    pub username: String,
    pub can_control_voice: bool,
    pub can_manage_messages: bool,
    pub allow_actions: bool,
    pub is_bot_owner: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AiAction {
    Play(String),
    Skip,
    Back,
    Pause,
    Resume,
    TogglePause,
    Stop,
    Shuffle,
    Loop(String),
    Autoplay(String),
    Volume(u16),
    Filter(String),
    Seek(String),
    Join(Option<String>),
    Leave,
    Mute(String),
    Deaf(String),
    TimerSet { minutes: u64, action: SleepTimerAction },
    TimerCancel,
    PlaylistLoad(String),
    PlaylistSave(String),
    Queue,
    Gif(String),
    Image { query: String, pinterest: bool },
    DeleteReply,
    Purge(u8),
    SendChannel { target: String, content: String },
    SendDm { target: String, content: String },
}

#[derive(Clone, Debug, Default)]
pub struct AiActionExecution {
    pub messages: Vec<String>,
    pub media_cards: Vec<Value>,
}

pub fn build_media_actions_prompt_block() -> String {
    "Kamu juga BISA langsung mencari & mengirim GIF (Tenor) atau gambar/foto (Pinterest & Web) ke chat dengan menaruh tag aksi di AKHIR jawabanmu:\n\
- [[ACTION:gif|kata kunci singkat, disarankan bahasa Inggris]] (kirim GIF Tenor, contoh: [[ACTION:gif|cat vibing]])\n\
- [[ACTION:pinterest|kata kunci gambar]] (cari & kirim gambar dari Pinterest)\n\
- [[ACTION:image|kata kunci gambar]] (cari & kirim gambar dari web / Pinterest)\n\
Aturan media: HANYA pakai tag ini jika user minta dikirimkan GIF, stiker reaksi, foto, meme, atau gambar. Jangan jelaskan atau tampilkan sintaks [[ACTION:...]] ke user."
        .to_string()
}

pub fn build_message_actions_prompt_block(state: &AppState, ctx: &AiActionContext) -> String {
    let mut block = "Kamu juga BISA menghapus pesan di Discord dengan menaruh tag aksi di AKHIR jawabanmu:\n\
- [[ACTION:delete_reply]] (hapus pesan yang sedang di-reply user, atau kalau tidak me-reply pesan apa pun, hapus pesan terakhir bot sendiri di channel ini)"
        .to_string();
    if ctx.allow_actions && ctx.guild_id.is_some() {
        block.push_str(
            "\n- [[ACTION:purge|jumlah]] (hapus 1-50 pesan terakhir di channel ini sebelum pesan pemicu; khusus Admin / Manage Messages)",
        );
    }
    block.push_str(
        "\nAturan hapus pesan: Kalau user me-reply pesan atau meminta 'hapus pesannya', 'delete ini', 'hapus pesanmu', atau 'bersihin N pesan', LANGSUNG jalankan tag [[ACTION:delete_reply]] atau [[ACTION:purge|N]] dan jawab singkat (misal 'Oke, kuhapus.')—JANGAN bilang kamu tidak bisa menghapus pesan dari Discord.",
    );

    let can_send_channel =
        ctx.is_bot_owner || (ctx.allow_actions && ctx.can_manage_messages && ctx.guild_id.is_some());
    if can_send_channel || ctx.is_bot_owner {
        block.push_str("\n\nKamu juga BISA langsung mengirim pesan ke channel lain atau DM user:");
        if can_send_channel {
            block.push_str(
                "\n- [[ACTION:send_channel|channel_id atau #nama_channel|isi pesan]] (kirim pesan langsung ke channel Discord tujuan)",
            );
            let channels: Vec<String> = state
                .all_text_channels()
                .into_iter()
                .filter(|(_, ch)| ctx.is_bot_owner || Some(ch.guild_id) == ctx.guild_id)
                .take(15)
                .map(|(gname, ch)| {
                    if ctx.is_bot_owner {
                        format!("#{} ({} / {})", ch.name, ch.id, gname)
                    } else {
                        format!("#{} ({})", ch.name, ch.id)
                    }
                })
                .collect();
            if !channels.is_empty() {
                block.push_str(&format!("\nText channel tersedia: {}.", channels.join(", ")));
            }
        }
        if ctx.is_bot_owner {
            block.push_str(
                "\n- [[ACTION:send_dm|user_id, <@user_id>, atau username|isi pesan]] (buka DM dan kirim pesan langsung ke user tersebut)",
            );
        }
        block.push_str(
            "\nAturan kirim pesan: Jika user yang berwenang menyuruhmu mengirim pesan ke channel lain atau DM ke seseorang (misal 'kirim ini ke channel ...', 'kirim ini ke DM @nama ...'), LANGSUNG jalankan tag [[ACTION:send_channel|...]] atau [[ACTION:send_dm|...]] dengan isi pesan lengkap yang diminta—JANGAN bilang kamu tidak punya aksi/akses kirim ke channel lain atau DM.",
        );
    }

    block
}

pub fn build_actions_prompt_block(state: &AppState, guild_id: Option<u64>) -> String {
    let mut lines = Vec::new();

    let voice_state = match state.get_status() {
        VoiceStatus::Connected { .. } => {
            let ch = state
                .channel_id()
                .map(|id| {
                    let name = state
                        .guild_id()
                        .and_then(|g| state.channel_name(g, id))
                        .unwrap_or_else(|| format!("#{id}"));
                    format!("{name} (<#{id}>)")
                })
                .unwrap_or_else(|| "Connected".to_string());
            format!("Connected di {ch}")
        }
        VoiceStatus::Paused => "Di luar voice (Paused)".to_string(),
        VoiceStatus::Connecting => "Connecting".to_string(),
        VoiceStatus::Disconnected { .. } => "Reconnecting".to_string(),
        VoiceStatus::Idle => "Standby (belum di voice)".to_string(),
    };
    lines.push(format!(
        "Status Voice: {voice_state} | Loop: {} | AutoPlay: {} | Volume: {}% | Filter: {}",
        state.loop_mode_label(),
        if state.is_autoplay() { "ON" } else { "OFF" },
        state.volume_percent(),
        format_filter_label(&state.audio_filter()),
    ));

    if let Some(track) = state.current_track() {
        let q_len = state.queue_snapshot().len();
        let dur = format_track_duration(track.duration_secs);
        let paused_txt = if state.is_music_paused() { " [PAUSED]" } else { "" };
        lines.push(format!(
            "Sedang diputar{paused_txt}: '{}' oleh {} ({dur}), sisa antrean: {q_len} lagu.",
            track.title, track.author
        ));
    }

    if let Some(gid) = guild_id {
        let vcs: Vec<String> = state
            .all_voice_channels()
            .into_iter()
            .filter(|(_, vc)| vc.guild_id == gid)
            .take(12)
            .map(|(_, vc)| format!("{} ({})", vc.name, vc.id))
            .collect();
        if !vcs.is_empty() {
            lines.push(format!("Voice channel tersedia: {}.", vcs.join(", ")));
        }
    }

    let playlists: Vec<String> = state
        .list_playlists()
        .into_iter()
        .take(10)
        .map(|p| format!("{} ({} lagu)", p.name, p.tracks.len()))
        .collect();
    if !playlists.is_empty() {
        lines.push(format!("Saved playlist: {}.", playlists.join(", ")));
    }

    lines.push(
        "Kamu BISA langsung mengontrol musik & voice bot ini dengan menaruh tag aksi di AKHIR jawabanmu (maks 3 aksi per pesan):\n\
- [[ACTION:play|judul atau link YouTube/Spotify/SoundCloud]]\n\
- [[ACTION:skip]] | [[ACTION:back]] | [[ACTION:pause]] | [[ACTION:resume]] | [[ACTION:stop]] | [[ACTION:shuffle]] | [[ACTION:queue]]\n\
- [[ACTION:loop|off]] atau [[ACTION:loop|track]] atau [[ACTION:loop|queue]] atau [[ACTION:loop|toggle]]\n\
- [[ACTION:autoplay|on]] atau [[ACTION:autoplay|off]] atau [[ACTION:autoplay|toggle]]\n\
- [[ACTION:volume|10-150]]\n\
- [[ACTION:filter|off|bassboost|nightcore|slowed|vaporwave|8d|karaoke|tremolo]]\n\
- [[ACTION:seek|mm:ss atau +15/-15]]\n\
- [[ACTION:join]] (masuk ke voice channel pengirim) atau [[ACTION:join|nama atau ID voice channel]] | [[ACTION:leave]]\n\
- [[ACTION:mute|on|off|toggle]] | [[ACTION:deaf|on|off|toggle]]\n\
- [[ACTION:timer|menit|leave]] atau [[ACTION:timer|menit|stop]] atau [[ACTION:timer|cancel]]\n\
- [[ACTION:playlist_load|nama]] | [[ACTION:playlist_save|nama]]\n\
Aturan: HANYA tulis tag [[ACTION:...]] jika user benar-benar meminta bot menjalankan aksi tersebut. Jangan jelaskan atau tampilkan sintaks [[ACTION:...]] ke user. Tetap balas secara natural & singkat."
            .to_string(),
    );

    lines.join("\n")
}

fn parse_single_action(raw: &str) -> Option<AiAction> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut parts = trimmed.split('|');
    let cmd = parts.next()?.trim().to_ascii_lowercase();
    let arg1 = parts.next().map(|s| s.trim()).unwrap_or("");
    let arg2 = parts.next().map(|s| s.trim()).unwrap_or("");

    match cmd.as_str() {
        "play" | "p" | "putar" | "setel" => {
            if arg1.is_empty() {
                None
            } else {
                // Rejoin in case title/URL had '|'
                let rest = trimmed
                    .split_once('|')
                    .map(|(_, r)| r.trim())
                    .unwrap_or(arg1);
                if rest.is_empty() {
                    None
                } else {
                    Some(AiAction::Play(rest.chars().take(250).collect()))
                }
            }
        }
        "skip" | "next" => Some(AiAction::Skip),
        "back" | "prev" | "previous" => Some(AiAction::Back),
        "pause" | "jeda" => Some(AiAction::Pause),
        "resume" | "unpause" | "lanjut" => Some(AiAction::Resume),
        "toggle_pause" | "togglepause" => Some(AiAction::TogglePause),
        "stop" | "berhenti" => Some(AiAction::Stop),
        "shuffle" | "acak" => Some(AiAction::Shuffle),
        "loop" | "repeat" => {
            let mode = if arg1.is_empty() { "toggle" } else { arg1 };
            Some(AiAction::Loop(mode.to_ascii_lowercase()))
        }
        "autoplay" | "auto" => {
            let mode = if arg1.is_empty() { "toggle" } else { arg1 };
            Some(AiAction::Autoplay(mode.to_ascii_lowercase()))
        }
        "volume" | "vol" => {
            let digits: String = arg1.chars().filter(|c| c.is_ascii_digit()).collect();
            let v = digits.parse::<u32>().ok()?.clamp(10, 150) as u16;
            Some(AiAction::Volume(v))
        }
        "filter" | "eq" => {
            let preset = if arg1.is_empty() { "off" } else { arg1 };
            Some(AiAction::Filter(preset.to_ascii_lowercase()))
        }
        "seek" => {
            if arg1.is_empty() {
                None
            } else {
                Some(AiAction::Seek(arg1.to_string()))
            }
        }
        "join" | "connect" | "masuk" | "move" => {
            if arg1.is_empty() {
                Some(AiAction::Join(None))
            } else {
                Some(AiAction::Join(Some(arg1.to_string())))
            }
        }
        "leave" | "dc" | "disconnect" | "keluar" => Some(AiAction::Leave),
        "mute" => {
            let mode = if arg1.is_empty() { "toggle" } else { arg1 };
            Some(AiAction::Mute(mode.to_ascii_lowercase()))
        }
        "deaf" | "deafen" => {
            let mode = if arg1.is_empty() { "toggle" } else { arg1 };
            Some(AiAction::Deaf(mode.to_ascii_lowercase()))
        }
        "timer" | "sleep" => {
            let a1 = arg1.to_ascii_lowercase();
            if matches!(a1.as_str(), "cancel" | "off" | "stop" | "0" | "batal") {
                Some(AiAction::TimerCancel)
            } else {
                let digits: String = a1.chars().filter(|c| c.is_ascii_digit()).collect();
                let mins = digits.parse::<u64>().ok()?.clamp(1, 480);
                let act = if arg2.eq_ignore_ascii_case("stop") {
                    SleepTimerAction::StopMusic
                } else {
                    SleepTimerAction::LeaveVoice
                };
                Some(AiAction::TimerSet {
                    minutes: mins,
                    action: act,
                })
            }
        }
        "playlist_load" | "load_playlist" | "pl_load" => {
            if arg1.is_empty() {
                None
            } else {
                Some(AiAction::PlaylistLoad(arg1.to_string()))
            }
        }
        "playlist_save" | "save_playlist" | "pl_save" => {
            if arg1.is_empty() {
                None
            } else {
                Some(AiAction::PlaylistSave(arg1.to_string()))
            }
        }
        "queue" | "antrean" => Some(AiAction::Queue),
        "gif" | "tenor" => {
            let rest = trimmed.split_once('|').map(|(_, r)| r.trim()).unwrap_or(arg1);
            if rest.is_empty() {
                None
            } else {
                Some(AiAction::Gif(rest.chars().take(150).collect()))
            }
        }
        "pinterest" | "pin" => {
            let rest = trimmed.split_once('|').map(|(_, r)| r.trim()).unwrap_or(arg1);
            if rest.is_empty() {
                None
            } else {
                Some(AiAction::Image {
                    query: rest.chars().take(150).collect(),
                    pinterest: true,
                })
            }
        }
        "image" | "gambar" | "img" | "foto" | "pic" => {
            let rest = trimmed.split_once('|').map(|(_, r)| r.trim()).unwrap_or(arg1);
            if rest.is_empty() {
                None
            } else {
                Some(AiAction::Image {
                    query: rest.chars().take(150).collect(),
                    pinterest: false,
                })
            }
        }
        "delete" | "delete_reply" | "delete_msg" | "hapus" | "unsend" => {
            let digits: String = arg1.chars().filter(|c| c.is_ascii_digit()).collect();
            if let Ok(n) = digits.parse::<u32>() {
                if n > 1 {
                    return Some(AiAction::Purge(n.clamp(1, 50) as u8));
                }
            }
            Some(AiAction::DeleteReply)
        }
        "purge" | "clear" | "bulk_delete" | "hapus_banyak" => {
            let digits: String = arg1.chars().filter(|c| c.is_ascii_digit()).collect();
            let count = digits.parse::<u32>().unwrap_or(5).clamp(1, 50) as u8;
            Some(AiAction::Purge(count))
        }
        "send_channel" | "say_channel" | "kirim_channel" | "channel_send" | "send_to" => {
            let (target, content) = split_target_and_content(trimmed)?;
            Some(AiAction::SendChannel { target, content })
        }
        "send_dm" | "dm" | "dm_user" | "kirim_dm" | "senddm" => {
            let (target, content) = split_target_and_content(trimmed)?;
            Some(AiAction::SendDm { target, content })
        }
        _ => None,
    }
}

fn split_target_and_content(trimmed_action: &str) -> Option<(String, String)> {
    let rest = trimmed_action.split_once('|').map(|(_, r)| r.trim())?;
    let (target_raw, content_raw) = rest.split_once('|')?;
    let target = target_raw.trim();
    let content = content_raw.trim();
    if target.is_empty() || content.is_empty() {
        return None;
    }
    Some((
        target.chars().take(180).collect(),
        content.chars().take(4000).collect(),
    ))
}

pub fn extract_actions(reply: &str) -> (String, Vec<AiAction>) {
    let mut cleaned = String::with_capacity(reply.len());
    let mut actions = Vec::new();
    let mut rest = reply;

    while let Some(open_idx) = rest.find("[[") {
        cleaned.push_str(&rest[..open_idx]);
        let after_open = &rest[open_idx + 2..];
        let Some(close_idx) = after_open.find("]]") else {
            cleaned.push_str(&rest[open_idx..]);
            rest = "";
            break;
        };
        let inner = after_open[..close_idx].trim();
        let prefix_len = "action:".len();
        if inner
            .get(..prefix_len)
            .is_some_and(|p| p.eq_ignore_ascii_case("action:"))
        {
            let payload = &inner[prefix_len..];
            if actions.len() < MAX_ACTIONS_PER_REPLY {
                if let Some(act) = parse_single_action(payload) {
                    actions.push(act);
                }
            }
        } else {
            // Preserve non-action double-bracket text untouched
            cleaned.push_str(&rest[open_idx..open_idx + 2 + close_idx + 2]);
        }
        rest = &after_open[close_idx + 2..];
    }
    cleaned.push_str(rest);

    let trimmed = cleaned.trim().to_string();
    (trimmed, actions)
}

fn resolve_text_channel_target(
    state: &AppState,
    guild_id: Option<u64>,
    is_owner: bool,
    raw: &str,
) -> Result<u64, String> {
    let trimmed = raw.trim();
    let from_url = trimmed
        .split("discord.com/channels/")
        .nth(1)
        .and_then(|rest| rest.split('/').nth(1))
        .map(|s| s.split(['?', '#', ' ']).next().unwrap_or(s));
    let candidate = from_url.unwrap_or(trimmed);
    let stripped = candidate
        .trim()
        .trim_start_matches("<#")
        .trim_end_matches('>')
        .trim_start_matches('#')
        .trim();

    if let Ok(cid) = stripped.parse::<u64>() {
        if cid > 0 {
            return Ok(cid);
        }
    }

    let needle = stripped.to_ascii_lowercase();
    if needle.is_empty() {
        return Err("⚠️ Target channel kosong.".to_string());
    }
    let all = state.all_text_channels();
    let filtered: Vec<_> = all
        .into_iter()
        .filter(|(_, ch)| is_owner || Some(ch.guild_id) == guild_id)
        .collect();
    if let Some((_, ch)) = filtered
        .iter()
        .find(|(_, ch)| ch.name.eq_ignore_ascii_case(stripped))
    {
        return Ok(ch.id);
    }
    if let Some((_, ch)) = filtered
        .iter()
        .find(|(_, ch)| ch.name.to_ascii_lowercase().contains(&needle))
    {
        return Ok(ch.id);
    }

    Err(format!(
        "⚠️ Channel `{stripped}` tidak ditemukan. Coba sertakan ID channel atau `<#CHANNEL_ID>`."
    ))
}

fn resolve_dm_user_target(state: &AppState, channel_id: u64, raw: &str) -> Result<u64, String> {
    let stripped = raw
        .trim()
        .trim_start_matches("<@!")
        .trim_start_matches("<@")
        .trim_end_matches('>')
        .trim_start_matches('@')
        .trim();

    if let Ok(uid) = stripped.parse::<u64>() {
        if uid > 0 {
            return Ok(uid);
        }
    }
    if stripped.is_empty() {
        return Err("⚠️ Target user untuk DM kosong.".to_string());
    }

    let matches = state.find_matching_guild_members_all(stripped, 6);
    let exact: Vec<u64> = matches
        .iter()
        .filter(|(_, aliases)| aliases.iter().any(|a| a.eq_ignore_ascii_case(stripped)))
        .map(|(uid, _)| *uid)
        .collect();
    if exact.len() == 1 {
        return Ok(exact[0]);
    }
    if exact.len() > 1 {
        let opts: Vec<String> = exact.iter().take(4).map(|u| format!("<@{u}> (`{u}`)")).collect();
        return Err(format!(
            "⚠️ Ada lebih dari satu user bernama `{stripped}`: {}. Sebutkan ID usernya.",
            opts.join(", ")
        ));
    }

    let known = state.known_ai_users(channel_id);
    let mut known_exact = Vec::new();
    for (uid, name) in known {
        if name.eq_ignore_ascii_case(stripped) && !known_exact.contains(&uid) {
            known_exact.push(uid);
        }
    }
    if known_exact.len() == 1 {
        return Ok(known_exact[0]);
    }

    if matches.len() == 1 {
        return Ok(matches[0].0);
    }
    if !matches.is_empty() {
        let opts: Vec<String> = matches
            .iter()
            .take(4)
            .map(|(u, a)| format!("{} (`{u}`)", a.first().map(String::as_str).unwrap_or("User")))
            .collect();
        return Err(format!(
            "⚠️ User `{stripped}` ambigu ({}). Sebutkan username lengkap atau User ID.",
            opts.join(", ")
        ));
    }

    Err(format!(
        "⚠️ User `{stripped}` tidak ditemukan di cache server. Coba pakai User ID langsung."
    ))
}

fn resolve_voice_channel_target(
    state: &AppState,
    guild_id: Option<u64>,
    user_id: Option<u64>,
    target: Option<&str>,
) -> Option<(u64, u64)> {
    if let Some(raw) = target {
        let stripped = raw
            .trim()
            .trim_start_matches("<#")
            .trim_end_matches('>')
            .trim_start_matches('#')
            .trim();
        if let Ok(cid) = stripped.parse::<u64>() {
            let found_gid = state.find_voice_channel_guild(cid);
            let gid = match (guild_id, found_gid) {
                // Prevent cross-guild channel hijacking when guild_id is known
                (Some(req_gid), Some(fg)) if fg != req_gid => return None,
                (Some(req_gid), _) => req_gid,
                (None, Some(fg)) => fg,
                (None, None) => return None,
            };
            return Some((gid, cid));
        }
        let needle = stripped.to_ascii_lowercase();
        let all = state.all_voice_channels();
        // When invoked from a guild, strictly restrict lookup to that guild
        if let Some(gid) = guild_id {
            if let Some((_, vc)) = all
                .iter()
                .find(|(_, vc)| vc.guild_id == gid && vc.name.eq_ignore_ascii_case(stripped))
            {
                return Some((vc.guild_id, vc.id));
            }
            if let Some((_, vc)) = all.iter().find(|(_, vc)| {
                vc.guild_id == gid && vc.name.to_ascii_lowercase().contains(&needle)
            }) {
                return Some((vc.guild_id, vc.id));
            }
            return None;
        }
        if let Some((_, vc)) = all
            .iter()
            .find(|(_, vc)| vc.name.to_ascii_lowercase().contains(&needle))
        {
            return Some((vc.guild_id, vc.id));
        }
        return None;
    }

    if let (Some(gid), Some(uid)) = (guild_id, user_id) {
        if let Some(ch) = state.user_voice_channel(gid, uid) {
            return Some((gid, ch));
        }
    }
    None
}

pub async fn execute_actions(
    http: &Client,
    state: &Arc<AppState>,
    ctx: &AiActionContext,
    actions: Vec<AiAction>,
) -> AiActionExecution {
    let mut results = Vec::new();
    let mut media_cards = Vec::new();
    let mut joined_in_batch = false;

    for (idx, action) in actions.iter().cloned().enumerate() {
        let has_more = idx + 1 < actions.len();
        let allow_in_dm = matches!(
            action,
            AiAction::Gif(_) | AiAction::Image { .. } | AiAction::DeleteReply
        );
        if !ctx.allow_actions && !allow_in_dm {
            continue;
        }
        match action {
            AiAction::Play(query) => {
                if !joined_in_batch && !ensure_voice_for_play(state, ctx.guild_id, ctx.user_id) {
                    results.push(
                        "⚠️ Masuk voice channel dulu (atau sebut nama voice channelnya) biar aku bisa putar lagunya."
                            .to_string(),
                    );
                    continue;
                }
                match music::resolve_input(
                    http,
                    state,
                    &query,
                    ctx.username.clone(),
                    ctx.user_id,
                )
                .await
                {
                    Ok(music::ResolvedInput::Single(track)) => {
                        let title = track.title.clone();
                        let dur = format_track_duration(track.duration_secs);
                        let was_playing = state.current_track().is_some();
                        let pos = state.queue_snapshot().len() + 1;
                        state.send_music(MusicCommand::Enqueue(track));
                        state.log(format!("[AI Action] Play '{title}' by {}", ctx.username));
                        if was_playing {
                            results.push(format!(
                                "➕ Antrean **#{pos}**: **{title}** `({dur})`"
                            ));
                        } else {
                            results.push(format!("🎵 Memutar: **{title}** `({dur})`"));
                        }
                    }
                    Ok(music::ResolvedInput::Playlist { name, tracks }) => {
                        let count = tracks.len();
                        for track in tracks {
                            state.send_music(MusicCommand::Enqueue(track));
                        }
                        state.log(format!(
                            "[AI Action] Enqueued playlist '{name}' ({count} tracks) by {}",
                            ctx.username
                        ));
                        results.push(format!(
                            "📀 Memasukkan playlist **{name}** (**{count} lagu**) ke antrean."
                        ));
                    }
                    Err(err) => {
                        results.push(format!("❌ Gagal memutar `{query}`: {err}"));
                    }
                }
            }
            AiAction::Skip => {
                if state.current_track().is_some() {
                    state.send_music(MusicCommand::Skip);
                    state.log(format!("[AI Action] Skip by {}", ctx.username));
                    results.push("⏭️ Lagu dilewati.".to_string());
                } else {
                    results.push("⚪ Tidak ada lagu yang sedang diputar.".to_string());
                }
            }
            AiAction::Back => {
                if state.has_history() {
                    state.send_music(MusicCommand::Back);
                    state.log(format!("[AI Action] Back by {}", ctx.username));
                    results.push("⏮️ Memutar lagu sebelumnya.".to_string());
                } else {
                    results.push("⚪ Belum ada riwayat lagu sebelumnya.".to_string());
                }
            }
            AiAction::Pause => {
                if state.current_track().is_none() {
                    results.push("⚪ Tidak ada lagu yang sedang diputar.".to_string());
                } else if !state.is_music_paused() {
                    state.send_music(MusicCommand::TogglePause);
                    state.log(format!("[AI Action] Pause by {}", ctx.username));
                    results.push("⏸️ Musik dijeda.".to_string());
                } else {
                    results.push("⏸️ Musik memang sudah dalam keadaan jeda.".to_string());
                }
            }
            AiAction::Resume => {
                if state.current_track().is_none() {
                    results.push("⚪ Tidak ada lagu yang sedang dijeda.".to_string());
                } else if state.is_music_paused() {
                    state.send_music(MusicCommand::TogglePause);
                    state.log(format!("[AI Action] Resume by {}", ctx.username));
                    results.push("▶️ Musik dilanjutkan.".to_string());
                } else {
                    results.push("▶️ Musik sudah sedang diputar.".to_string());
                }
            }
            AiAction::TogglePause => {
                if state.current_track().is_some() {
                    let will_pause = !state.is_music_paused();
                    state.send_music(MusicCommand::TogglePause);
                    results.push(if will_pause {
                        "⏸️ Musik dijeda.".to_string()
                    } else {
                        "▶️ Musik dilanjutkan.".to_string()
                    });
                } else {
                    results.push("⚪ Tidak ada lagu yang sedang diputar.".to_string());
                }
            }
            AiAction::Stop => {
                state.send_music(MusicCommand::Stop);
                state.log(format!("[AI Action] Stop by {}", ctx.username));
                results.push("⏹️ Musik dihentikan & antrean dikosongkan.".to_string());
            }
            AiAction::Shuffle => {
                let q_len = state.queue_snapshot().len();
                if q_len < 2 {
                    results.push("⚪ Antrean kurang dari 2 lagu untuk diacak.".to_string());
                } else {
                    state.send_music(MusicCommand::Shuffle);
                    state.log(format!("[AI Action] Shuffle by {}", ctx.username));
                    results.push(format!("🔀 Antrean diacak (**{q_len} lagu**)."));
                }
            }
            AiAction::Loop(mode) => {
                let target = match mode.as_str() {
                    "off" | "mati" | "none" | "0" => Some(0u8),
                    "track" | "song" | "single" | "1" | "lagu" | "on" => Some(1u8),
                    "queue" | "all" | "playlist" | "2" | "antrean" => Some(2u8),
                    _ => None,
                };
                match target {
                    Some(m) => {
                        state.set_loop_mode(m);
                        state.send_music(MusicCommand::SetLoop(m));
                    }
                    None => {
                        let next = state.cycle_loop_mode();
                        state.send_music(MusicCommand::SetLoop(next));
                    }
                }
                let label = state.loop_mode_label();
                state.log(format!("[AI Action] Loop -> {label} by {}", ctx.username));
                results.push(format!("🔁 Loop mode: **{label}**."));
            }
            AiAction::Autoplay(mode) => {
                let on = match mode.as_str() {
                    "on" | "true" | "1" | "aktif" => state.set_autoplay(true),
                    "off" | "false" | "0" | "mati" => state.set_autoplay(false),
                    _ => state.toggle_autoplay(),
                };
                state.send_music(MusicCommand::SetAutoplay(on));
                state.log(format!(
                    "[AI Action] AutoPlay -> {} by {}",
                    if on { "ON" } else { "OFF" },
                    ctx.username
                ));
                results.push(format!(
                    "✨ AutoPlay: **{}**.",
                    if on { "ON" } else { "OFF" }
                ));
            }
            AiAction::Volume(vol) => {
                let clamped = vol.clamp(10, 150);
                state.send_music(MusicCommand::SetVolume(clamped));
                state.log(format!("[AI Action] Volume -> {clamped}% by {}", ctx.username));
                results.push(format!("🔊 Volume diatur ke **{clamped}%**."));
            }
            AiAction::Filter(preset) => {
                let norm = state.set_audio_filter(&preset);
                state.send_music(MusicCommand::SetFilter(norm.clone()));
                let label = format_filter_label(&norm);
                state.log(format!("[AI Action] Filter -> {norm} by {}", ctx.username));
                results.push(format!("🎛️ Filter audio: **{label}**."));
            }
            AiAction::Seek(raw) => {
                if state.current_track().is_none() {
                    results.push("⚪ Tidak ada lagu yang sedang diputar untuk di-seek.".to_string());
                    continue;
                }
                match parse_seek_input(&raw) {
                    Ok((true, delta_secs)) => {
                        state.send_music(MusicCommand::SeekRelative(delta_secs.saturating_mul(1000)));
                        let sign = if delta_secs >= 0 { "+" } else { "" };
                        results.push(format!("⏩ Seek `{sign}{delta_secs} detik`."));
                    }
                    Ok((false, abs_secs)) => {
                        let secs = abs_secs.max(0) as u64;
                        state.send_music(MusicCommand::Seek(secs.saturating_mul(1000)));
                        results.push(format!("⏩ Loncat ke posisi `{}`.", format_mm_ss(secs)));
                    }
                    Err(err) => {
                        results.push(format!("❌ Format seek tidak valid: {err}"));
                    }
                }
            }
            AiAction::Join(target) => {
                if !ctx.can_control_voice {
                    results.push(
                        "🔒 Kamu butuh izin **Manage Channels / Move Members / Admin** (atau aktifkan `PUBLIC_CONTROLS`) untuk memindahkan bot voice."
                            .to_string(),
                    );
                    continue;
                }
                match resolve_voice_channel_target(
                    state,
                    ctx.guild_id,
                    ctx.user_id,
                    target.as_deref(),
                ) {
                    Some((gid, ch)) => {
                        state.send_cmd(BotCommand::SetTarget {
                            guild_id: gid,
                            channel_id: ch,
                        });
                        joined_in_batch = true;
                        if has_more {
                            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                        }
                        state.log(format!(
                            "[AI Action] Join voice ch={ch} by {}",
                            ctx.username
                        ));
                        results.push(format!("🎧 Masuk ke voice channel <#{ch}>."));
                    }
                    None => {
                        results.push(
                            "⚠️ Tidak menemukan voice channelnya — masuk voice channel dulu atau sebut nama/#channel voice yang jelas."
                                .to_string(),
                        );
                    }
                }
            }
            AiAction::Leave => {
                if !ctx.can_control_voice {
                    results.push(
                        "🔒 Kamu butuh izin **Manage Channels / Move Members / Admin** (atau Owner) untuk mengeluarkan bot dari voice."
                            .to_string(),
                    );
                    continue;
                }
                state.send_cmd(BotCommand::Leave(ctx.guild_id));
                state.log(format!("[AI Action] Leave voice by {}", ctx.username));
                results.push("👋 Keluar dari voice channel.".to_string());
            }
            AiAction::Mute(mode) => {
                if !ctx.can_control_voice {
                    results.push("🔒 Kamu tidak punya izin kontrol voice untuk mute/unmute bot.".to_string());
                    continue;
                }
                let next = match mode.as_str() {
                    "on" | "true" | "1" => {
                        state.send_cmd(BotCommand::SetMute(true));
                        true
                    }
                    "off" | "false" | "0" => {
                        state.send_cmd(BotCommand::SetMute(false));
                        false
                    }
                    _ => {
                        let will = !state.is_muted();
                        state.send_cmd(BotCommand::ToggleMute);
                        will
                    }
                };
                results.push(format!(
                    "🎙️ Self-mute bot: **{}**.",
                    if next { "ON" } else { "OFF" }
                ));
            }
            AiAction::Deaf(mode) => {
                if !ctx.can_control_voice {
                    results.push("🔒 Kamu tidak punya izin kontrol voice untuk deafen/undeafen bot.".to_string());
                    continue;
                }
                let currently = state.is_deafened();
                let should_toggle = match mode.as_str() {
                    "on" | "true" | "1" => !currently,
                    "off" | "false" | "0" => currently,
                    _ => true,
                };
                let next = if should_toggle {
                    state.send_cmd(BotCommand::ToggleDeaf);
                    !currently
                } else {
                    currently
                };
                results.push(format!(
                    "🔇 Self-deafen bot: **{}**.",
                    if next { "ON" } else { "OFF" }
                ));
            }
            AiAction::TimerSet { minutes, action } => {
                state.set_sleep_timer(minutes, action, ctx.username.clone());
                let act_label = match action {
                    SleepTimerAction::LeaveVoice => "keluar voice",
                    SleepTimerAction::StopMusic => "stop musik",
                };
                state.log(format!(
                    "[AI Action] Sleep timer {minutes}m ({act_label}) by {}",
                    ctx.username
                ));
                results.push(format!(
                    "⏱️ Sleep timer dipasang: **{minutes} menit** ({act_label})."
                ));
            }
            AiAction::TimerCancel => {
                if state.clear_sleep_timer() {
                    results.push("⏱️ Sleep timer dibatalkan.".to_string());
                } else {
                    results.push("⚪ Tidak ada sleep timer yang aktif.".to_string());
                }
            }
            AiAction::PlaylistLoad(name) => {
                let Some(pl) = state.get_playlist_by_name(&name) else {
                    results.push(format!("❌ Playlist `{name}` tidak ditemukan."));
                    continue;
                };
                if !joined_in_batch && !ensure_voice_for_play(state, ctx.guild_id, ctx.user_id) {
                    results.push(
                        "⚠️ Masuk voice channel dulu sebelum memuat playlist.".to_string(),
                    );
                    continue;
                }
                let count = pl.tracks.len();
                for t in pl.tracks {
                    let rt = t.to_runtime_track(ctx.username.clone(), ctx.user_id);
                    state.send_music(MusicCommand::Enqueue(rt));
                }
                results.push(format!(
                    "💾 Playlist **{}** (**{count} lagu**) dimuat ke antrean.",
                    pl.name
                ));
            }
            AiAction::PlaylistSave(name) => {
                if state.get_playlist_by_name(&name).is_some() && !ctx.can_control_voice {
                    results.push(
                        "🔒 Playlist dengan nama tersebut sudah ada. Hanya Owner / Admin / Manage Channels yang boleh menimpanya."
                            .to_string(),
                    );
                    continue;
                }
                match state.save_current_playlist(&name, ctx.username.clone()) {
                    Ok((saved, count)) => {
                        results.push(format!(
                            "💾 Playlist **{saved}** (**{count} lagu**) berhasil disimpan!"
                        ));
                    }
                    Err(err) => {
                        results.push(format!("❌ Gagal simpan playlist: {err}"));
                    }
                }
            }
            AiAction::Queue => {
                let cur = state.current_track();
                let q = state.queue_snapshot();
                if cur.is_none() && q.is_empty() {
                    results.push("📜 Antrean musik sedang kosong.".to_string());
                } else {
                    let mut parts = Vec::new();
                    if let Some(t) = cur {
                        parts.push(format!("▶️ **{}**", t.title));
                    }
                    if !q.is_empty() {
                        let preview: Vec<String> = q
                            .iter()
                            .take(5)
                            .enumerate()
                            .map(|(i, t)| format!("{}. {}", i + 1, t.title))
                            .collect();
                        let extra = if q.len() > 5 {
                            format!(" *(+{} lainnya)*", q.len() - 5)
                        } else {
                            String::new()
                        };
                        parts.push(format!("Antrean: {}{extra}", preview.join(" • ")));
                    }
                    results.push(format!("📜 {}", parts.join("\n")));
                }
            }
            AiAction::Gif(query) => {
                if media_cards.len() >= 2 {
                    continue;
                }
                match media_search::search_gifs(http, &query).await {
                    Ok(items) => {
                        let cached = CachedMediaSearch {
                            query: query.clone(),
                            is_gif: true,
                            items,
                        };
                        let cache_id = state.cache_media_search(cached.clone());
                        media_cards.push(build_media_card(cache_id, &cached, 0, &ctx.username));
                        state.log(format!("[AI Action] GIF '{query}' by {}", ctx.username));
                    }
                    Err(err) => {
                        results.push(format!("❌ {err}"));
                    }
                }
            }
            AiAction::Image { query, pinterest } => {
                if media_cards.len() >= 2 {
                    continue;
                }
                match media_search::search_images(http, &query, pinterest).await {
                    Ok(items) => {
                        let cached = CachedMediaSearch {
                            query: query.clone(),
                            is_gif: false,
                            items,
                        };
                        let cache_id = state.cache_media_search(cached.clone());
                        media_cards.push(build_media_card(cache_id, &cached, 0, &ctx.username));
                        state.log(format!(
                            "[AI Action] Image ({}) '{query}' by {}",
                            if pinterest { "Pinterest" } else { "Web" },
                            ctx.username
                        ));
                    }
                    Err(err) => {
                        results.push(format!("❌ {err}"));
                    }
                }
            }
            AiAction::DeleteReply => {
                if ctx.channel_id == 0 {
                    results.push("⚠️ Channel tidak valid untuk menghapus pesan.".to_string());
                    continue;
                }
                let bot_id = state.bot_id.read().ok().and_then(|g| *g);
                let target = if let Some(tid) = ctx.reply_target_message_id {
                    let is_bot_msg = bot_id.is_some() && ctx.reply_target_author_id == bot_id;
                    Ok((tid, ctx.reply_target_author_id, is_bot_msg))
                } else {
                    match fetch_recent_messages(http, state, ctx.channel_id, 15, ctx.trigger_message_id).await {
                        Ok(msgs) => {
                            let found = msgs.into_iter().find_map(|m| {
                                let mid = m.get("id").and_then(Value::as_str)?.parse::<u64>().ok()?;
                                let aid = m.pointer("/author/id").and_then(Value::as_str).and_then(|s| s.parse::<u64>().ok());
                                if bot_id.is_some() && aid == bot_id {
                                    Some((mid, aid, true))
                                } else {
                                    None
                                }
                            });
                            found.ok_or_else(|| "⚪ Tidak ditemukan pesan bot terbaru untuk dihapus.".to_string())
                        }
                        Err(err) => Err(err),
                    }
                };
                let (target_msg_id, target_author_id, is_bot_msg) = match target {
                    Ok(t) => t,
                    Err(msg_err) => {
                        results.push(msg_err);
                        continue;
                    }
                };
                let is_self_user_msg = ctx.user_id.is_some() && target_author_id == ctx.user_id;
                let permitted = if is_bot_msg {
                    true
                } else if ctx.guild_id.is_none() {
                    false
                } else {
                    ctx.can_manage_messages || is_self_user_msg
                };
                if !permitted {
                    if ctx.guild_id.is_none() {
                        results.push("⚠️ Di DM aku hanya bisa menghapus pesanku sendiri.".to_string());
                    } else {
                        results.push(
                            "🔒 Kamu perlu izin **Manage Messages** atau **Administrator** untuk menghapus pesan member lain."
                                .to_string(),
                        );
                    }
                    continue;
                }
                match delete_discord_message(http, state, ctx.channel_id, target_msg_id).await {
                    Ok(()) => {
                        state.log(format!(
                            "[AI Action] Deleted message {target_msg_id} in ch={} by {}",
                            ctx.channel_id, ctx.username
                        ));
                        results.push("🗑️ Pesan dihapus.".to_string());
                    }
                    Err(err) => {
                        results.push(err);
                    }
                }
            }
            AiAction::Purge(count) => {
                if ctx.guild_id.is_none() {
                    results.push("⚠️ Hapus banyak pesan sekaligus hanya tersedia di server.".to_string());
                    continue;
                }
                if !ctx.can_manage_messages {
                    results.push(
                        "🔒 Kamu butuh izin **Manage Messages** atau **Administrator** untuk menghapus banyak pesan."
                            .to_string(),
                    );
                    continue;
                }
                if ctx.channel_id == 0 {
                    results.push("⚠️ Channel tidak valid.".to_string());
                    continue;
                }
                let target_count = count.clamp(1, 50);
                match fetch_recent_messages(http, state, ctx.channel_id, target_count, ctx.trigger_message_id).await {
                    Ok(msgs) => {
                        let ids: Vec<u64> = msgs
                            .iter()
                            .filter_map(|m| m.get("id").and_then(Value::as_str)?.parse::<u64>().ok())
                            .collect();
                        match bulk_delete_messages(http, state, ctx.channel_id, &ids).await {
                            Ok((0, skipped)) if skipped > 0 => {
                                results.push("⚠️ Tidak ada pesan yang bisa dihapus massal (semuanya lebih dari 14 hari).".to_string());
                            }
                            Ok((0, _)) => {
                                results.push("⚪ Tidak ada pesan yang ditemukan untuk dihapus.".to_string());
                            }
                            Ok((deleted, skipped)) => {
                                state.log(format!(
                                    "[AI Action] Purged {deleted} messages in ch={} by {}",
                                    ctx.channel_id, ctx.username
                                ));
                                let extra = if skipped > 0 {
                                    format!(" *({skipped} pesan >14 hari dilewati)*")
                                } else {
                                    String::new()
                                };
                                results.push(format!("🧹 **{deleted} pesan** berhasil dihapus.{extra}"));
                            }
                            Err(err) => results.push(err),
                        }
                    }
                    Err(err) => results.push(err),
                }
            }
            AiAction::SendChannel { target, content } => {
                if !ctx.is_bot_owner && !(ctx.guild_id.is_some() && ctx.can_manage_messages) {
                    results.push(
                        "🔒 Kamu butuh izin **Manage Messages / Admin** (atau Owner Bot) untuk mengirim pesan ke channel lain."
                            .to_string(),
                    );
                    continue;
                }
                let target_cid = match resolve_text_channel_target(
                    state,
                    ctx.guild_id,
                    ctx.is_bot_owner,
                    &target,
                ) {
                    Ok(cid) => cid,
                    Err(err) => {
                        results.push(err);
                        continue;
                    }
                };
                if !ctx.is_bot_owner {
                    let target_gid = fetch_channel_guild_id(http, state, target_cid).await;
                    if target_gid != ctx.guild_id {
                        results.push(
                            "🔒 Kamu hanya bisa mengirim pesan ke channel di server ini."
                                .to_string(),
                        );
                        continue;
                    }
                }
                match send_chunked_text_checked(http, state, target_cid, &content).await {
                    Ok(total_chunks) => {
                        state.log(format!(
                            "[AI Action] Sent {total_chunks} message(s) to ch={target_cid} by {}",
                            ctx.username
                        ));
                        results.push(format!(
                            "✅ Pesan terkirim ke <#{target_cid}> (`{target_cid}`)."
                        ));
                    }
                    Err(err) => results.push(err),
                }
            }
            AiAction::SendDm { target, content } => {
                if !ctx.is_bot_owner {
                    results.push(
                        "🔒 Hanya **Owner Bot** yang bisa menyuruh bot mengirim DM ke user lain."
                            .to_string(),
                    );
                    continue;
                }
                let target_uid = match resolve_dm_user_target(state, ctx.channel_id, &target) {
                    Ok(uid) => uid,
                    Err(err) => {
                        results.push(err);
                        continue;
                    }
                };
                let dm_ch_id = match open_dm_channel(http, state, target_uid).await {
                    Ok(cid) => cid,
                    Err(err) => {
                        results.push(err);
                        continue;
                    }
                };
                match send_chunked_text_checked(http, state, dm_ch_id, &content).await {
                    Ok(total_chunks) => {
                        state.log(format!(
                            "[AI Action] Sent {total_chunks} DM(s) to user={target_uid} by {}",
                            ctx.username
                        ));
                        results.push(format!(
                            "✅ DM terkirim ke <@{target_uid}> (`{target_uid}`)."
                        ));
                    }
                    Err(err) => results.push(err),
                }
            }
        }
    }

    AiActionExecution {
        messages: results,
        media_cards,
    }
}

#[cfg(test)]
mod tests {
    use super::{extract_actions, AiAction};
    use crate::state::SleepTimerAction;

    #[test]
    fn extracts_and_strips_multiple_actions_safely() {
        let raw = "Siap, aku puterin lagunya sekalian nyalain loop ya!\n[[ACTION:play|Yorushika - Say It]]\n[[action:loop|track]]\n[[ACTION:volume|85]]\n[[ACTION:skip]]";
        let (clean, actions) = extract_actions(raw);
        assert_eq!(clean, "Siap, aku puterin lagunya sekalian nyalain loop ya!");
        assert_eq!(
            actions,
            vec![
                AiAction::Play("Yorushika - Say It".to_string()),
                AiAction::Loop("track".to_string()),
                AiAction::Volume(85),
            ]
        );
    }

    #[test]
    fn parses_timer_join_and_preserves_normal_brackets() {
        let raw = "Oke [info] [[bukan aksi]] masuk voice dulu [[ACTION:join|Tongkrongan]] [[ACTION:timer|30|leave]]";
        let (clean, actions) = extract_actions(raw);
        assert_eq!(clean, "Oke [info] [[bukan aksi]] masuk voice dulu");
        assert_eq!(
            actions,
            vec![
                AiAction::Join(Some("Tongkrongan".to_string())),
                AiAction::TimerSet {
                    minutes: 30,
                    action: SleepTimerAction::LeaveVoice
                }
            ]
        );
    }

    #[test]
    fn parses_media_actions() {
        let raw = "Nih gif sama gambarnya! [[ACTION:gif|cat vibing]] [[ACTION:pinterest|anime sunset]] [[ACTION:image|mountain lake]]";
        let (clean, actions) = extract_actions(raw);
        assert_eq!(clean, "Nih gif sama gambarnya!");
        assert_eq!(
            actions,
            vec![
                AiAction::Gif("cat vibing".to_string()),
                AiAction::Image {
                    query: "anime sunset".to_string(),
                    pinterest: true
                },
                AiAction::Image {
                    query: "mountain lake".to_string(),
                    pinterest: false
                }
            ]
        );
    }

    #[test]
    fn parses_delete_and_purge_actions() {
        let raw = "Oke kuhapus [[ACTION:delete_reply]] [[ACTION:purge|12]] [[ACTION:hapus|5]]";
        let (clean, actions) = extract_actions(raw);
        assert_eq!(clean, "Oke kuhapus");
        assert_eq!(
            actions,
            vec![AiAction::DeleteReply, AiAction::Purge(12), AiAction::Purge(5)]
        );
    }

    #[test]
    fn parses_send_channel_and_send_dm_actions() {
        let raw = "Siap kukirim! [[ACTION:send_channel|123456789012345678|Halo | semua]] [[ACTION:send_dm|@eguen_21|hai]]";
        let (clean, actions) = extract_actions(raw);
        assert_eq!(clean, "Siap kukirim!");
        assert_eq!(
            actions,
            vec![
                AiAction::SendChannel {
                    target: "123456789012345678".to_string(),
                    content: "Halo | semua".to_string(),
                },
                AiAction::SendDm {
                    target: "@eguen_21".to_string(),
                    content: "hai".to_string(),
                },
            ]
        );
    }

    #[test]
    fn preserves_multibyte_utf8_double_brackets_without_panic() {
        let raw = "Mantap [[🔥🔥]] dan [[café☕]] serta [[action:volume|999999]]";
        let (clean, actions) = extract_actions(raw);
        assert_eq!(clean, "Mantap [[🔥🔥]] dan [[café☕]] serta");
        assert_eq!(actions, vec![AiAction::Volume(150)]);
    }
}
