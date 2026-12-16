mod interactions;
mod messages;
mod panel;

use serde_json::{json, Value};

pub use interactions::{
    handle_ai_ask_slash, handle_ai_component, handle_ai_menu_slash, handle_ai_modal,
    handle_ai_reset_slash, handle_ai_voice_slash,
};
pub use messages::{
    display_name_from_msg, handle_ai_dm_message, handle_ai_freeform_mention, handle_ai_mention,
    handle_ai_non_mention, ingest_message_users,
};

pub(super) fn ai_allowed_mentions(include_replied_user: bool) -> Value {
    if include_replied_user {
        json!({
            "parse": ["users"],
            "replied_user": true
        })
    } else {
        json!({
            "parse": ["users"]
        })
    }
}
