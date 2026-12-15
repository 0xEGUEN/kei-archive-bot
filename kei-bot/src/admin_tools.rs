use crate::state::{AppState, MusicCommand};

pub const DEFAULT_RESET_VOLUME: u16 = 100;

#[derive(Clone, Debug)]
pub struct MaintenanceSnapshot {
    pub search_cache_count: usize,
    pub lyrics_cache_count: usize,
    pub history_count: usize,
    pub audio_filter: String,
    pub volume: u16,
}

#[derive(Clone, Debug)]
pub struct ResetSummary {
    pub cleared_search: usize,
    pub cleared_lyrics: usize,
    pub previous_filter: String,
    pub previous_volume: u16,
}

pub fn format_filter_label(preset: &str) -> &'static str {
    match preset.trim().to_ascii_lowercase().as_str() {
        "bassboost" => "Bassboost",
        "nightcore" => "Nightcore",
        "slowed" => "Slowed",
        "vaporwave" => "Vaporwave",
        "8d" => "8D Audio",
        "karaoke" => "Karaoke",
        "tremolo" => "Tremolo",
        _ => "Normal (Off)",
    }
}

pub fn maintenance_snapshot(state: &AppState) -> MaintenanceSnapshot {
    let search_cache_count = state.search_cache.read().map(|m| m.len()).unwrap_or(0);
    let lyrics_cache_count = state.lyrics_cache.read().map(|m| m.len()).unwrap_or(0);
    let history_count = state.music_history.read().map(|h| h.len()).unwrap_or(0);

    MaintenanceSnapshot {
        search_cache_count,
        lyrics_cache_count,
        history_count,
        audio_filter: state.audio_filter(),
        volume: state.volume_percent(),
    }
}

pub fn clear_memory_caches(state: &AppState, actor: &str) -> (usize, usize) {
    let cleared_search = state
        .search_cache
        .write()
        .map(|mut map| {
            let count = map.len();
            map.clear();
            count
        })
        .unwrap_or(0);

    let cleared_lyrics = state
        .lyrics_cache
        .write()
        .map(|mut map| {
            let count = map.len();
            map.clear();
            count
        })
        .unwrap_or(0);

    state.log(format!(
        "[Admin] ({actor}) Cleared memory caches (search={cleared_search}, lyrics={cleared_lyrics})."
    ));

    (cleared_search, cleared_lyrics)
}

pub fn clear_music_history(state: &AppState, actor: &str) -> usize {
    let cleared = state
        .music_history
        .write()
        .map(|mut hist| {
            let count = hist.len();
            hist.clear();
            count
        })
        .unwrap_or(0);

    state.log(format!(
        "[Admin] ({actor}) Cleared music history ({cleared} track(s))."
    ));

    cleared
}

pub fn reset_audio_filter(state: &AppState, actor: &str) -> String {
    let previous = state.audio_filter();
    state.set_audio_filter("off");
    state.send_music(MusicCommand::SetFilter("off".to_string()));
    state.log(format!(
        "[Admin] ({actor}) Reset audio filter ({previous} -> off)."
    ));
    previous
}

pub fn reset_audio_volume(state: &AppState, actor: &str) -> u16 {
    let previous = state.volume_percent();
    state.set_volume_percent(DEFAULT_RESET_VOLUME);
    state.persist_state();
    state.send_music(MusicCommand::SetVolume(DEFAULT_RESET_VOLUME));
    state.log(format!(
        "[Admin] ({actor}) Reset audio volume ({previous}% -> {DEFAULT_RESET_VOLUME}%)."
    ));
    previous
}

pub fn reset_cache_and_filter(state: &AppState, actor: &str) -> ResetSummary {
    let (cleared_search, cleared_lyrics) = clear_memory_caches(state, actor);
    let previous_filter = reset_audio_filter(state, actor);
    let previous_volume = reset_audio_volume(state, actor);

    ResetSummary {
        cleared_search,
        cleared_lyrics,
        previous_filter,
        previous_volume,
    }
}
