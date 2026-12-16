use serde_json::{json, Value};

use crate::{config::atomic_write_file, state::Track};

pub const PLAYLISTS_FILE: &str = ".bin/playlists.json";
const MAX_PLAYLISTS: usize = 25;
const MAX_TRACKS_PER_PLAYLIST: usize = 50;

#[derive(Clone, Debug)]
pub struct SavedTrack {
    pub title: String,
    pub author: String,
    pub webpage_url: String,
    pub duration_secs: Option<u64>,
    pub thumbnail: Option<String>,
}

#[derive(Clone, Debug)]
pub struct SavedPlaylist {
    pub name: String,
    pub saved_by: String,
    pub tracks: Vec<SavedTrack>,
}

impl SavedTrack {
    pub fn from_track(t: &Track) -> Self {
        Self {
            title: t.title.clone(),
            author: t.author.clone(),
            webpage_url: t.webpage_url.clone(),
            duration_secs: t.duration_secs,
            thumbnail: t.thumbnail.clone(),
        }
    }

    pub fn to_runtime_track(&self, requested_by: String, requested_by_id: Option<u64>) -> Track {
        let is_spotify = self.webpage_url.contains("open.spotify.com/");
        let is_playable_url = !is_spotify
            && (self.webpage_url.starts_with("http://")
                || self.webpage_url.starts_with("https://"))
            && !self.webpage_url.eq_ignore_ascii_case("https://youtube.com")
            && !self.webpage_url.eq_ignore_ascii_case("https://youtube.com/");
        let lazy_query = if is_playable_url {
            self.webpage_url.clone()
        } else if !self.author.is_empty()
            && !self.author.eq_ignore_ascii_case("Unknown Artist")
            && !self.author.eq_ignore_ascii_case("Spotify")
        {
            format!("{} - {} audio", self.author, self.title)
        } else {
            format!("{} audio", self.title)
        };

        Track {
            title: self.title.clone(),
            author: self.author.clone(),
            thumbnail: self.thumbnail.clone(),
            webpage_url: self.webpage_url.clone(),
            encoded: None,
            lazy_query: Some(lazy_query),
            duration_secs: self.duration_secs,
            requested_by,
            requested_by_id,
        }
    }
}

pub fn load_playlists() -> Vec<SavedPlaylist> {
    let Ok(raw) = std::fs::read_to_string(PLAYLISTS_FILE) else {
        return Vec::new();
    };
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(&raw) else {
        return Vec::new();
    };

    items
        .into_iter()
        .filter_map(|item| {
            let name = item.get("name").and_then(Value::as_str)?.trim().to_string();
            if name.is_empty() {
                return None;
            }
            let saved_by = item
                .get("saved_by")
                .and_then(Value::as_str)
                .unwrap_or("User")
                .to_string();
            let tracks = item
                .get("tracks")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .take(MAX_TRACKS_PER_PLAYLIST)
                        .filter_map(|t| {
                            let title = t.get("title").and_then(Value::as_str)?.to_string();
                            let author = t
                                .get("author")
                                .and_then(Value::as_str)
                                .unwrap_or("Unknown Artist")
                                .to_string();
                            let webpage_url = t
                                .get("webpage_url")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            let duration_secs = t.get("duration_secs").and_then(Value::as_u64);
                            let thumbnail = t
                                .get("thumbnail")
                                .and_then(Value::as_str)
                                .map(String::from);
                            Some(SavedTrack {
                                title,
                                author,
                                webpage_url,
                                duration_secs,
                                thumbnail,
                            })
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();

            if tracks.is_empty() {
                return None;
            }
            Some(SavedPlaylist {
                name,
                saved_by,
                tracks,
            })
        })
        .take(MAX_PLAYLISTS)
        .collect()
}

pub fn write_playlists(playlists: &[SavedPlaylist]) {
    let data: Vec<Value> = playlists
        .iter()
        .take(MAX_PLAYLISTS)
        .map(|pl| {
            let tracks_json: Vec<Value> = pl
                .tracks
                .iter()
                .take(MAX_TRACKS_PER_PLAYLIST)
                .map(|t| {
                    json!({
                        "title": t.title,
                        "author": t.author,
                        "webpage_url": t.webpage_url,
                        "duration_secs": t.duration_secs,
                        "thumbnail": t.thumbnail
                    })
                })
                .collect();
            json!({
                "name": pl.name,
                "saved_by": pl.saved_by,
                "tracks": tracks_json
            })
        })
        .collect();

    atomic_write_file(PLAYLISTS_FILE, &Value::Array(data).to_string());
}

pub fn sanitize_playlist_name(raw: &str) -> String {
    raw.trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(36)
        .collect::<String>()
        .trim()
        .to_string()
}
