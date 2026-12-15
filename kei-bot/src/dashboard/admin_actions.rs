use std::sync::Arc;

use serde_json::{json, Value};

use crate::{
    admin_tools::{self, format_filter_label, DEFAULT_RESET_VOLUME},
    state::AppState,
};

pub fn build_maintenance_json(state: &AppState) -> Value {
    let snap = admin_tools::maintenance_snapshot(state);
    json!({
        "search_cache_count": snap.search_cache_count,
        "lyrics_cache_count": snap.lyrics_cache_count,
        "history_count": snap.history_count,
        "audio_filter": snap.audio_filter,
        "audio_filter_label": format_filter_label(&snap.audio_filter),
        "volume": snap.volume
    })
}

pub fn handle_action(state: &Arc<AppState>, action: &str) -> Option<Result<String, String>> {
    match action {
        "admin_reset_all" => {
            let summary = admin_tools::reset_cache_and_filter(state, "Web UI");
            Some(Ok(format!(
                "Reset selesai! Cache dibersihkan (Search: {}, Lyrics: {}), Filter: {} → Normal, Volume: {}% → {}%.",
                summary.cleared_search,
                summary.cleared_lyrics,
                format_filter_label(&summary.previous_filter),
                summary.previous_volume,
                DEFAULT_RESET_VOLUME
            )))
        }
        "admin_clear_cache" => {
            let (search_n, lyrics_n) = admin_tools::clear_memory_caches(state, "Web UI");
            Some(Ok(format!(
                "Cache memori dibersihkan (Search: {search_n} entri, Lyrics: {lyrics_n} entri)."
            )))
        }
        "admin_reset_filter" => {
            let prev = admin_tools::reset_audio_filter(state, "Web UI");
            Some(Ok(format!(
                "Filter audio direset ({} → Normal).",
                format_filter_label(&prev)
            )))
        }
        "admin_reset_volume" => {
            let prev = admin_tools::reset_audio_volume(state, "Web UI");
            Some(Ok(format!(
                "Volume direset ke default ({prev}% → {DEFAULT_RESET_VOLUME}%)."
            )))
        }
        "admin_clear_history" => {
            let cleared = admin_tools::clear_music_history(state, "Web UI");
            Some(Ok(format!(
                "Riwayat lagu dibersihkan ({cleared} lagu dihapus)."
            )))
        }
        _ => None,
    }
}
