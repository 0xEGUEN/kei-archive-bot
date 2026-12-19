mod menu_hub;
mod music_panel;
mod node_panel;
mod voice_panel;

use serde_json::{json, Value};

use crate::state::AppState;

pub use menu_hub::{build_menu_hub, MENU_BANNER_BYTES, MENU_BANNER_FILENAME};
pub use music_panel::{
    build_music_panel, build_music_panel_with_card_ref, build_queue_embed, clean_music_title,
    sync_music_panel, sync_music_panel_with_card, track_card_key,
};
pub use node_panel::{build_add_node_modal, build_node_panel};
pub use voice_panel::{build_leave_reply, build_voice_panel};

pub fn bot_author(state: &AppState, label: &str) -> Value {
    let bot_icon = state.bot_avatar_url.read().ok().and_then(|g| g.clone());
    let mut obj = json!({ "name": label });
    if let Some(icon) = bot_icon {
        obj["icon_url"] = json!(icon);
    }
    obj
}
