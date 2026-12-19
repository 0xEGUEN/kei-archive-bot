use reqwest::Client;

use crate::{
    music::{lavalink, spotify},
    state::{AppState, Track},
};

pub enum ResolvedInput {
    Single(Track),
    Playlist { name: String, tracks: Vec<Track> },
}

fn normalize_music_url(query: &str) -> String {
    let trimmed = query.trim();
    if let Some(spotify_url) = spotify::normalize_spotify_uri(trimmed) {
        return spotify_url;
    }

    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("music.youtube.com/watch") {
        if let Some(q_idx) = trimmed.find('?') {
            for pair in trimmed[q_idx + 1..].split('&') {
                if let Some(vid) = pair.strip_prefix("v=") {
                    let clean_vid = vid.split('#').next().unwrap_or(vid).trim();
                    if !clean_vid.is_empty() {
                        return format!("https://www.youtube.com/watch?v={clean_vid}");
                    }
                }
            }
        }
    }

    if let Some(rest) = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))
    {
        let prefix_len = lower.len() - rest.len();
        let orig_rest = &trimmed[prefix_len..];
        let (host, path_and_query) = orig_rest.split_once('/').unwrap_or((orig_rest, ""));
        let host_low = host.to_ascii_lowercase();
        if matches!(
            host_low.as_str(),
            "youtube.com" | "www.youtube.com" | "m.youtube.com"
        ) {
            if let Some(after_shorts) = path_and_query.strip_prefix("shorts/") {
                let clean_vid = after_shorts
                    .split(['/', '?', '#'])
                    .next()
                    .unwrap_or("")
                    .trim();
                if !clean_vid.is_empty()
                    && clean_vid
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
                {
                    return format!("https://www.youtube.com/watch?v={clean_vid}");
                }
            }
        }
    }

    trimmed.to_string()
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

    let normalized = normalize_music_url(query);

    // Primary: Lavalink v4 handles YouTube, YT Music, Spotify (LavaSrc), SoundCloud, Deezer, HTTP, search
    match lavalink::load_tracks(http, state, &normalized, requested_by.clone(), requested_by_id)
        .await
    {
        Ok(res) => Ok(res),
        Err(err) => {
            // If a public Lavalink node doesn't have the Spotify plugin enabled, parse Spotify metadata & resolve via Lavalink search
            if spotify::is_spotify_url(&normalized) {
                state.log(format!(
                    "[Music] Lavalink direct Spotify failed ({err}), using Spotify embed fallback..."
                ));
                spotify::resolve_spotify_input(
                    http,
                    state,
                    &normalized,
                    requested_by,
                    requested_by_id,
                )
                .await
            } else {
                Err(err)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::normalize_music_url;

    #[test]
    fn normalizes_yt_music_shorts_and_spotify_uri() {
        assert_eq!(
            normalize_music_url("https://music.youtube.com/watch?v=dQw4w9WgXcQ&list=RD123"),
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ"
        );
        assert_eq!(
            normalize_music_url("https://www.youtube.com/shorts/dQw4w9WgXcQ?feature=share"),
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ"
        );
        assert_eq!(
            normalize_music_url("spotify:track:4uLU6hMCjMI75M1A2tKUQC"),
            "https://open.spotify.com/track/4uLU6hMCjMI75M1A2tKUQC"
        );
        assert_eq!(
            normalize_music_url("yoasobi idol"),
            "yoasobi idol"
        );
    }
}
