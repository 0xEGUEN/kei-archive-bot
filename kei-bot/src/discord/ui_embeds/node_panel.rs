use serde_json::{json, Value};

use super::bot_author;
use crate::{music::lavalink, state::AppState};

pub fn build_add_node_modal() -> Value {
    json!({
        "type": 9,
        "data": {
            "custom_id": "node:add_submit",
            "title": "Tambah Lavalink Node Sendiri",
            "components": [
                {
                    "type": 1,
                    "components": [{
                        "type": 4,
                        "custom_id": "host",
                        "label": "Host / Domain / IP",
                        "style": 1,
                        "required": true,
                        "placeholder": "lavalink-free.cratehost.in"
                    }]
                },
                {
                    "type": 1,
                    "components": [{
                        "type": 4,
                        "custom_id": "port",
                        "label": "Port",
                        "style": 1,
                        "required": true,
                        "value": "443",
                        "placeholder": "443 atau 2333"
                    }]
                },
                {
                    "type": 1,
                    "components": [{
                        "type": 4,
                        "custom_id": "password",
                        "label": "Password",
                        "style": 1,
                        "required": true,
                        "placeholder": "youshallnotpass"
                    }]
                },
                {
                    "type": 1,
                    "components": [{
                        "type": 4,
                        "custom_id": "secure",
                        "label": "Secure SSL? (true / false)",
                        "style": 1,
                        "required": false,
                        "value": "true",
                        "placeholder": "true (port 443) atau false (HTTP)"
                    }]
                },
                {
                    "type": 1,
                    "components": [{
                        "type": 4,
                        "custom_id": "label",
                        "label": "Nama Node (opsional)",
                        "style": 1,
                        "required": false,
                        "placeholder": "node-pribadi"
                    }]
                }
            ]
        }
    })
}

pub fn build_node_panel(state: &AppState) -> Value {
    let active = state.active_lavalink();
    let voice_ok = state.is_lavalink_voice_connected();
    let nodes = lavalink::available_nodes(state);
    let custom_nodes = state.custom_lavalink_nodes();
    let has_custom = !custom_nodes.is_empty();

    let (active_name, active_url, color) = match &active {
        Some(s) => (
            format!("🟢 `{}`", s.name),
            format!("`{}`", s.base_url),
            if voice_ok { 0x2ECC71u32 } else { 0xF1C40Fu32 },
        ),
        None => (
            "🟡 *Menghubungkan...*".to_string(),
            "`-`".to_string(),
            0xE67E22u32,
        ),
    };

    let mut seen_values = std::collections::HashSet::new();
    let mut default_marked = false;
    let options: Vec<Value> = nodes
        .iter()
        .filter_map(|n| {
            let value: String = n.name.chars().take(100).collect();
            if value.is_empty() || !seen_values.insert(value.to_ascii_lowercase()) {
                return None;
            }
            let is_cur = !default_marked
                && active.as_ref().map(|a| a.name == n.name).unwrap_or(false);
            if is_cur {
                default_marked = true;
            }
            let is_custom = custom_nodes
                .iter()
                .any(|c| c.host.eq_ignore_ascii_case(&n.host) && c.port == n.port);
            let prefix = if is_custom { "⭐ " } else { "" };
            let label = if is_cur {
                format!("{prefix}{} (Aktif)", n.name)
            } else {
                format!("{prefix}{}", n.name)
            };
            let desc: String = format!(
                "{}:{} ({})",
                n.host,
                n.port,
                if n.secure { "SSL" } else { "HTTP" }
            )
            .chars()
            .take(100)
            .collect();
            Some(json!({
                "label": label.chars().take(100).collect::<String>(),
                "value": value,
                "description": desc,
                "default": is_cur
            }))
        })
        .take(25)
        .collect();

    let mut components = vec![json!({
        "type": 1,
        "components": [
            {
                "type": 2,
                "style": 3,
                "label": "➕ Tambah Node",
                "custom_id": "node:add_modal"
            },
            {
                "type": 2,
                "style": 1,
                "label": "🔄 Pindah Node",
                "custom_id": "node:next"
            },
            {
                "type": 2,
                "style": 4,
                "label": "🗑️ Hapus Custom",
                "custom_id": "node:clear_custom",
                "disabled": !has_custom
            },
            {
                "type": 2,
                "style": 2,
                "label": "🔃 Refresh",
                "custom_id": "node:refresh"
            },
            {
                "type": 2,
                "style": 2,
                "label": "📖 Menu",
                "custom_id": "menu:page:0"
            }
        ]
    })];

    if !options.is_empty() {
        components.push(json!({
            "type": 1,
            "components": [
                {
                    "type": 3,
                    "custom_id": "node:select",
                    "placeholder": "Pilih server audio Lavalink...",
                    "options": options
                }
            ]
        }));
    }

    json!({
        "embeds": [
            {
                "author": bot_author(state, "LAVALINK AUDIO NODES"),
                "title": "🌐 Server Audio (Lavalink v4)",
                "color": color,
                "description": "Ganti server lewat dropdown, atau klik **➕ Tambah Node** untuk memasukkan server Lavalink sendiri (otomatis disimpan).",
                "fields": [
                    { "name": "Node Aktif", "value": active_name, "inline": true },
                    { "name": "Voice Audio", "value": if voice_ok { "🟢 Terhubung" } else { "⚪ Standby" }, "inline": true },
                    { "name": "Volume", "value": format!("`{}%`", state.volume_percent()), "inline": true },
                    { "name": "Endpoint", "value": active_url, "inline": false }
                ],
                "footer": { "text": format!("Custom nodes tersimpan: {} • Volume 100% paling lancar (passthrough)", custom_nodes.len()) }
            }
        ],
        "components": components
    })
}
