use std::{collections::HashSet, sync::Arc, time::Duration};

use reqwest::Client;

use crate::{
    discord::ui_embeds::clean_music_title,
    games::shuffle_slice,
    music::{lavalink, ResolvedInput},
    state::{AppState, MusicCommand},
};

pub const MUSIC_QUIZ_BASE_POINTS: u64 = 40;

#[derive(Clone, Debug)]
pub struct MusicQuizRound {
    pub real_title: String,
    pub real_author: String,
    pub real_url: String,
    pub real_thumbnail: Option<String>,
    pub source_pool: String,
    pub options: [String; 4],
    pub correct_idx: usize,
    pub attempted_users: HashSet<u64>,
    pub wrong_guesses: usize,
    pub solved_by: Option<(u64, String, u64, u64)>, // (uid, name, earned, streak)
}

#[derive(Clone)]
struct QuizSongSeed {
    label: String,
    author: String,
    query: String,
}

const BUILTIN_QUIZ_SONGS: &[(&str, &str, &str)] = &[
    // Anime & J-Pop
    ("YOASOBI - Idol", "YOASOBI", "YOASOBI Idol official audio"),
    ("YOASOBI - Racing Into The Night (Yoru ni Kakeru)", "YOASOBI", "YOASOBI Yoru ni Kakeru official audio"),
    ("Kenshi Yonezu - Kick Back", "Kenshi Yonezu", "Kenshi Yonezu Kick Back audio"),
    ("Creepy Nuts - Bling-Bang-Bang-Born", "Creepy Nuts", "Creepy Nuts Bling Bang Bang Born audio"),
    ("LiSA - Gurenge", "LiSA", "LiSA Gurenge official audio"),
    ("Yorushika - Say It (Itte)", "Yorushika", "Yorushika Itte official audio"),
    ("Ado - Usseewa", "Ado", "Ado Usseewa official audio"),
    ("Fujii Kaze - Shinunoga E-Wa", "Fujii Kaze", "Fujii Kaze Shinunoga E-Wa audio"),
    // Indonesia Hits
    ("Tulus - Hati-Hati di Jalan", "Tulus", "Tulus Hati Hati di Jalan official audio"),
    ("Hindia - Evaluasi", "Hindia", "Hindia Evaluasi official audio"),
    ("Bernadya - Satu Bulan", "Bernadya", "Bernadya Satu Bulan official audio"),
    ("Sheila on 7 - Dan", "Sheila on 7", "Sheila on 7 Dan official audio"),
    ("Dewa 19 - Kangen", "Dewa 19", "Dewa 19 Kangen official audio"),
    ("NOAH - Separuh Aku", "NOAH", "NOAH Separuh Aku official audio"),
    ("Mahalini - Sial", "Mahalini", "Mahalini Sial official audio"),
    ("Juicy Luicy - Lantas", "Juicy Luicy", "Juicy Luicy Lantas official audio"),
    // Global Hits
    ("The Weeknd - Blinding Lights", "The Weeknd", "The Weeknd Blinding Lights official audio"),
    ("Bruno Mars - Locked Out of Heaven", "Bruno Mars", "Bruno Mars Locked Out of Heaven audio"),
    ("Linkin Park - Numb", "Linkin Park", "Linkin Park Numb official audio"),
    ("Coldplay - Viva La Vida", "Coldplay", "Coldplay Viva La Vida official audio"),
    ("Alan Walker - Faded", "Alan Walker", "Alan Walker Faded official audio"),
    ("Imagine Dragons - Believer", "Imagine Dragons", "Imagine Dragons Believer official audio"),
    ("Rick Astley - Never Gonna Give You Up", "Rick Astley", "Rick Astley Never Gonna Give You Up audio"),
    ("Daft Punk - Get Lucky", "Daft Punk", "Daft Punk Get Lucky official audio"),
];

fn build_song_pool(state: &AppState) -> (Vec<QuizSongSeed>, String) {
    let mut from_playlists = Vec::new();
    let mut seen_labels = HashSet::new();

    for pl in state.list_playlists() {
        for t in pl.tracks {
            let clean = clean_music_title(&t.title);
            let key = clean.to_ascii_lowercase();
            if clean.chars().count() < 3 || !seen_labels.insert(key) {
                continue;
            }
            let query = if t.webpage_url.starts_with("http") {
                t.webpage_url.clone()
            } else {
                format!("{} {}", t.author, clean)
            };
            from_playlists.push(QuizSongSeed {
                label: clean.chars().take(74).collect(),
                author: t.author,
                query,
            });
        }
    }

    if from_playlists.len() >= 4 {
        return (
            from_playlists,
            "Saved Playlists Server".to_string(),
        );
    }

    let builtin: Vec<QuizSongSeed> = BUILTIN_QUIZ_SONGS
        .iter()
        .map(|(label, author, query)| QuizSongSeed {
            label: (*label).to_string(),
            author: (*author).to_string(),
            query: (*query).to_string(),
        })
        .collect();

    (builtin, "Katalog Hits (Anime / Indo / Global)".to_string())
}

pub async fn start_music_quiz_round(
    http: &Client,
    state: &Arc<AppState>,
) -> Result<MusicQuizRound, String> {
    if state.target().is_none() {
        for _ in 0..8 {
            tokio::time::sleep(Duration::from_millis(150)).await;
            if state.target().is_some() {
                break;
            }
        }
    }
    if state.target().is_none() {
        return Err(
            "Masuk ke **Voice Channel** dulu (atau pilih channel lewat `/voice`) agar bot bisa memutar cuplikan lagu!"
                .to_string(),
        );
    }
    if state.active_lavalink().is_none() {
        return Err("Server audio Lavalink sedang menghubungkan, coba lagi beberapa detik lagi.".to_string());
    }

    let (mut pool, source_pool) = build_song_pool(state);
    if pool.len() < 4 {
        return Err("Jumlah lagu tidak cukup untuk memulai Music Quiz.".to_string());
    }
    shuffle_slice(&mut pool);

    // Try up to 3 candidates from the shuffled pool in case a track fails to resolve on Lavalink
    let mut chosen_seed: Option<QuizSongSeed> = None;
    let mut resolved_track = None;

    for candidate in pool.iter().take(3) {
        if let Ok(loaded) =
            lavalink::load_tracks(http, state, &candidate.query, "Music Quiz".to_string(), None)
                .await
        {
            let track_opt = match loaded {
                ResolvedInput::Single(t) => Some(t),
                ResolvedInput::Playlist { mut tracks, .. } => tracks.drain(..).next(),
            };
            if let Some(t) = track_opt {
                if t.encoded.is_some() {
                    chosen_seed = Some(candidate.clone());
                    resolved_track = Some(t);
                    break;
                }
            }
        }
    }

    let (seed, mut track) = match (chosen_seed, resolved_track) {
        (Some(s), Some(t)) => (s, t),
        _ => {
            return Err(
                "Gagal memuat audio lagu dari Lavalink. Coba klik lagi atau cek `/node`."
                    .to_string(),
            );
        }
    };

    let real_title = seed.label.clone();
    let real_author = if !seed.author.is_empty() && !seed.author.eq_ignore_ascii_case("Unknown Artist") {
        seed.author.clone()
    } else {
        track.author.clone()
    };
    let real_url = track.webpage_url.clone();
    let real_thumbnail = track.thumbnail.clone();
    let duration_secs = track.duration_secs;

    // Pick 3 distinct decoy options from pool
    let mut decoys: Vec<String> = pool
        .into_iter()
        .filter(|s| !s.label.eq_ignore_ascii_case(&real_title))
        .map(|s| s.label)
        .take(3)
        .collect();
    if decoys.len() < 3 {
        return Err("Gagal menyusun 4 pilihan lagu.".to_string());
    }

    let mut tagged = vec![
        (real_title.clone(), true),
        (decoys.remove(0), false),
        (decoys.remove(0), false),
        (decoys.remove(0), false),
    ];
    shuffle_slice(&mut tagged);
    let correct_idx = tagged.iter().position(|(_, ok)| *ok).unwrap_or(0);
    let options = [
        tagged[0].0.clone(),
        tagged[1].0.clone(),
        tagged[2].0.clone(),
        tagged[3].0.clone(),
    ];

    // Anti-cheat masking: hide the real title/author/cover from Now Playing, /queue, & Web Dashboard!
    track.title = "🎵 ??? (Tebak Lagu Sedang Berlangsung!)".to_string();
    track.author = "Kei Music Quiz".to_string();
    track.thumbnail = None;
    track.webpage_url = "https://discord.com".to_string();
    track.requested_by = "Music Quiz".to_string();
    track.requested_by_id = None;

    state.send_music(MusicCommand::Stop);
    tokio::time::sleep(Duration::from_millis(120)).await;
    state.send_music(MusicCommand::Enqueue(track));

    // Jump slightly into the track (~25s-35s) if it's a full song so players hear the melody/chorus faster
    if duration_secs.is_some_and(|d| d >= 90) {
        let st_seek = Arc::clone(state);
        tokio::spawn(async move {
            for _ in 0..25 {
                tokio::time::sleep(Duration::from_millis(160)).await;
                if st_seek
                    .current_track()
                    .is_some_and(|t| t.requested_by == "Music Quiz")
                {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    st_seek.send_music(MusicCommand::Seek(30_000));
                    break;
                }
            }
        });
    }

    Ok(MusicQuizRound {
        real_title,
        real_author,
        real_url,
        real_thumbnail,
        source_pool,
        options,
        correct_idx,
        attempted_users: HashSet::new(),
        wrong_guesses: 0,
        solved_by: None,
    })
}

#[cfg(test)]
mod tests {
    use super::BUILTIN_QUIZ_SONGS;
    use std::collections::HashSet;

    #[test]
    fn builtin_quiz_songs_are_unique_and_sized_for_discord_buttons() {
        assert!(BUILTIN_QUIZ_SONGS.len() >= 16);
        let mut seen = HashSet::new();
        for (label, _, query) in BUILTIN_QUIZ_SONGS {
            assert!(seen.insert(label.to_ascii_lowercase()));
            assert!(label.chars().count() <= 74);
            assert!(!query.is_empty());
        }
    }
}
