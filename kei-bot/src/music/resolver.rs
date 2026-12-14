use reqwest::Client;

use crate::{
    music::{lavalink, spotify},
    state::{AppState, Track},
};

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
            "Masukkan judul lagu, link YouTube / YouTube Music, Spotify, atau SoundCloud."
                .to_string(),
        );
    }

    let normalized = normalize_youtube_music_url(query);

    // Primary: Lavalink v4 handles YouTube, YT Music, Spotify (LavaSrc), SoundCloud, Deezer, HTTP, search
    match lavalink::load_tracks(http, state, &normalized, requested_by.clone(), requested_by_id)
        .await
    {
        Ok(res) => Ok(res),
        Err(err) => {
            // If a public Lavalink node doesn't have the Spotify plugin enabled, parse Spotify metadata & resolve via Lavalink search
            if spotify::is_spotify_url(query) {
                state.log(format!(
                    "[Music] Lavalink direct Spotify failed ({err}), using Spotify embed fallback..."
                ));
                spotify::resolve_spotify_input(http, state, query, requested_by, requested_by_id)
                    .await
            } else {
                Err(err)
            }
        }
    }
}
