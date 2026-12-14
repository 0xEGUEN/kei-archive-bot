pub mod player;
pub mod spotify;
pub mod stream;
pub mod ytdlp;

use reqwest::Client;

use crate::state::{AppState, Track};

pub use player::spawn_music_player;

pub enum ResolvedInput {
    Single(Track),
    Playlist { name: String, tracks: Vec<Track> },
}

fn normalize_youtube_music_url(query: &str) -> String {
    let lower = query.to_ascii_lowercase();
    if lower.contains("music.youtube.com/watch") {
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

pub async fn resolve_input(
    http: &Client,
    state: &AppState,
    raw_query: &str,
    requested_by: String,
    requested_by_id: Option<u64>,
) -> Result<ResolvedInput, String> {
    let query = raw_query.trim();
    if query.is_empty() {
        return Err(
            "Masukkan judul lagu, link YouTube / YouTube Music, atau link Spotify.".to_string(),
        );
    }

    if spotify::is_spotify_url(query) {
        return spotify::resolve_spotify_input(http, state, query, requested_by, requested_by_id)
            .await;
    }

    let normalized = normalize_youtube_music_url(query);
    let track =
        ytdlp::resolve_ytdlp_track(http, state, &normalized, requested_by, requested_by_id).await?;
    Ok(ResolvedInput::Single(track))
}
