use serde_json::{json, Value};

use crate::{
    ai::{self, AiReadyState},
    discord::ui_embeds::bot_author,
    state::AppState,
};

pub fn build_ai_panel(state: &AppState, channel_id: u64, notice: Option<&str>) -> Value {
    let (status_kind, status_label) = ai::status_summary(state);
    let (total_channels, total_msgs) = state.ai_memory_counts();
    let ch_msgs = state.ai_channel_memory_count(channel_id);
    let has_key = state.config.ai.api_key.is_some();
    let ai_enabled = state.is_ai_enabled();
    let dm_enabled = state.is_dm_enabled();
    let voice_ai_enabled = state.is_ai_voice_enabled();
    let dedicated_ch = state
        .ai_channel_id()
        .map(|id| format!("<#{id}>"))
        .unwrap_or_else(|| "*Belum diatur (pakai `/ask` / `@Bot`)*".to_string());
    let dm_label = if dm_enabled {
        "🟢 **ON** *(Balas DM otomatis)*"
    } else {
        "⏸️ **OFF** *(DM diabaikan)*"
    };
    let voice_ai_label = if voice_ai_enabled {
        "🚧 **ON (Dev)**"
    } else {
        "🚧 **OFF (Dev)**"
    };
    let bot_name = state
        .bot_username
        .read()
        .map(|s| s.clone())
        .unwrap_or_else(|_| "Bot".to_string());

    let base_desc = match status_kind {
        "ready" => format!(
            "Ngobrol langsung dengan AI yang sadar konteks musik & memori channel.\n• Ketik **`/ask <pertanyaan>`**, tag **`@{bot_name} <pesan>`**, atau **reply** balasan bot.\n• Klik **`💬 Tanya AI`** di bawah untuk kirim prompt lewat form."
        ),
        "disabled" => ai::AI_DISABLED_NOTICE.to_string(),
        _ => ai::AI_DEV_NOTICE.to_string(),
    };

    let (description, color) = match notice {
        Some(msg) => (format!("✅ **{msg}**\n\n{base_desc}"), 0x2ECC71u32),
        None => {
            let c = match status_kind {
                "ready" => 0x5865F2u32,
                "disabled" => 0x95A5A6u32,
                _ => 0xF1C40Fu32,
            };
            (base_desc, c)
        }
    };

    let toggle_label = if ai_enabled {
        "⏸️ Matikan AI"
    } else {
        "▶️ Aktifkan AI"
    };

    let usage = state.ai_usage_snapshot();
    let mut usage_lines = vec![format!(
        "Terpakai: **`{}`** token *(In: `{}` • Out: `{}` • `{}` req)*",
        ai::format_token_count(usage.total_tokens),
        ai::format_token_count(usage.prompt_tokens),
        ai::format_token_count(usage.completion_tokens),
        ai::format_token_count(usage.request_count),
    )];
    if usage.last_total_tokens > 0 {
        let est = if usage.last_estimated { " ~est" } else { "" };
        usage_lines.push(format!(
            "Terakhir: `{}` token{est} *(In `{}` / Out `{}`)*",
            ai::format_token_count(usage.last_total_tokens),
            ai::format_token_count(usage.last_prompt_tokens),
            ai::format_token_count(usage.last_completion_tokens),
        ));
    }
    if let Some(ref credits) = usage.provider_credits_label {
        usage_lines.push(format!("Kuota Live API: **{credits}**"));
    } else if let Some(rem) = usage.provider_remaining_tokens {
        let mut live = match usage.provider_limit_tokens {
            Some(lim) => format!(
                "Sisa Live API: **`{}` / `{}`** token",
                ai::format_token_count(rem),
                ai::format_token_count(lim)
            ),
            None => format!("Sisa Live API: **`{}`** token", ai::format_token_count(rem)),
        };
        if let Some(ref rst) = usage.provider_reset_tokens {
            live.push_str(&format!(" *(reset `{rst}`)*"));
        }
        usage_lines.push(live);
    }
    if let Some(limit) = usage.token_limit {
        let remaining = limit.saturating_sub(usage.total_tokens);
        usage_lines.push(format!(
            "Sisa Kuota Paket: **`{}` / `{}`** token",
            ai::format_token_count(remaining),
            ai::format_token_count(limit)
        ));
        usage_lines.push(ai::build_usage_bar(usage.total_tokens, limit));
    } else if usage.provider_remaining_tokens.is_none() && usage.provider_credits_label.is_none() {
        usage_lines.push(
            "*Tips: set `AI_TOKEN_LIMIT` di `.env` atau Web Dashboard untuk hitung sisa token paket.*"
                .to_string(),
        );
    }

    json!({
        "embeds": [{
            "author": bot_author(state, "AI CHAT & MEDIA ASSISTANT"),
            "title": "🤖 Menu AI Chat (Music-Aware)",
            "color": color,
            "description": description,
            "fields": [
                {
                    "name": "📡 Status & Model",
                    "value": format!(
                        "{status_label}\nProvider: `{}` • Model: `{}`",
                        state.config.ai.provider_name,
                        state.ai_model()
                    ),
                    "inline": false
                },
                {
                    "name": "📊 Token Usage & Sisa Kuota",
                    "value": usage_lines.join("\n"),
                    "inline": false
                },
                {
                    "name": "🧠 Memori Percakapan",
                    "value": format!(
                        "Channel ini: `{ch_msgs}` pesan\nTotal aktif: `{total_msgs}` pesan (`{total_channels}` channel)"
                    ),
                    "inline": true
                },
                {
                    "name": "💬 Channel AI, DM & Voice AI",
                    "value": format!("{dedicated_ch}\nDM Bot: {dm_label} • Voice AI: {voice_ai_label}"),
                    "inline": true
                }
            ],
            "footer": { "text": "Gunakan /ai, /ask, /ai-reset, @Bot token • Konfigurasi lengkap di Web Dashboard" }
        }],
        "components": [
            {
                "type": 1,
                "components": [
                    {
                        "type": 2,
                        "style": 1,
                        "label": "💬 Tanya AI",
                        "custom_id": "ai:ask_modal",
                        "disabled": !ai::is_ready(state)
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": "🧹 Reset Memori",
                        "custom_id": "ai:clear_channel",
                        "disabled": !has_key
                    },
                    {
                        "type": 2,
                        "style": if ai_enabled { 4 } else { 3 },
                        "label": toggle_label,
                        "custom_id": "ai:toggle",
                        "disabled": !has_key
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": "🔃 Refresh",
                        "custom_id": "ai:refresh"
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": "📖 Menu",
                        "custom_id": "menu:page:0"
                    }
                ]
            },
            {
                "type": 1,
                "components": [
                    {
                        "type": 2,
                        "style": 2,
                        "label": "📊 Cek Kuota API",
                        "custom_id": "ai:check_quota",
                        "disabled": !has_key
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": "♻️ Reset Counter Token",
                        "custom_id": "ai:reset_usage",
                        "disabled": !has_key
                    },
                    {
                        "type": 2,
                        "style": if dm_enabled { 3 } else { 2 },
                        "label": if dm_enabled { "💬 DM: ON" } else { "💬 DM: OFF" },
                        "custom_id": "ai:dm_toggle"
                    },
                    {
                        "type": 2,
                        "style": if voice_ai_enabled { 3 } else { 2 },
                        "label": if voice_ai_enabled { "🗣️ Voice AI: ON (Dev)" } else { "🗣️ Voice AI (Dev)" },
                        "custom_id": "ai:voice_panel"
                    }
                ]
            }
        ]
    })
}

pub fn build_ai_voice_panel(state: &AppState, notice: Option<&str>) -> Value {
    let voice_ai_enabled = state.is_ai_voice_enabled();
    let vc_status = match state.channel_id() {
        Some(ch) => format!("🟢 Terhubung / Target: <#{ch}>"),
        None => "⚪ Standby *(belum masuk voice channel)*".to_string(),
    };
    let toggle_state = if voice_ai_enabled {
        "🟢 **ENABLED** *(Menunggu rilis TTS/STT)*"
    } else {
        "⏸️ **DISABLED** *(Mati)*"
    };
    let (description, color) = match notice {
        Some(msg) => (
            format!(
                "✅ **{msg}**\n\n{}\n\n• **Tahap 1 (TTS Output):** Balasan AI dibacakan ke Voice Channel.\n• **Tahap 2 (STT + DAVE E2EE):** Dengar suara member di VC untuk ngobrol dua arah.",
                ai::AI_VOICE_DEV_NOTICE
            ),
            0x2ECC71u32,
        ),
        None => (
            format!(
                "{}\n\n• **Tahap 1 (TTS Output):** Balasan AI dibacakan ke Voice Channel.\n• **Tahap 2 (STT + DAVE E2EE):** Dengar suara member di VC untuk ngobrol dua arah.\n\n*Toggle di bawah menyimpan preferensi aktivasi Voice AI — audio TTS belum dikirim ke VC sampai pipeline suara selesai dibangun.*",
                ai::AI_VOICE_DEV_NOTICE
            ),
            0xF1C40Fu32,
        ),
    };

    json!({
        "embeds": [{
            "author": bot_author(state, "VOICE AI COMPANION • IN DEVELOPMENT"),
            "title": "🚧 Menu Voice AI Chat (Dalam Pengembangan)",
            "color": color,
            "description": description,
            "fields": [
                {
                    "name": "🛠️ Status Fitur",
                    "value": "🚧 **In Development** *(Preview Menu)*",
                    "inline": true
                },
                {
                    "name": "🎛️ Preferensi Voice AI",
                    "value": toggle_state,
                    "inline": true
                },
                {
                    "name": "🎧 Status Voice Channel",
                    "value": vc_status,
                    "inline": false
                }
            ],
            "footer": { "text": "Gunakan /ai-voice, @Bot voiceai, atau Web Dashboard → Admin & Status" }
        }],
        "components": [
            {
                "type": 1,
                "components": [
                    {
                        "type": 2,
                        "style": if voice_ai_enabled { 4 } else { 3 },
                        "label": if voice_ai_enabled { "⏸️ Disable Voice AI (Dev)" } else { "▶️ Enable Voice AI (Dev)" },
                        "custom_id": "ai:voice_toggle"
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": "🚧 Cek Status Pipeline",
                        "custom_id": "ai:voice_status"
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": "🤖 Menu AI",
                        "custom_id": "ai:refresh"
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": "🎛️ Voice Panel",
                        "custom_id": "voice:refresh"
                    },
                    {
                        "type": 2,
                        "style": 2,
                        "label": "📖 Menu",
                        "custom_id": "menu:page:0"
                    }
                ]
            }
        ]
    })
}

pub fn build_ai_ask_modal() -> Value {
    json!({
        "custom_id": "ai:ask_submit",
        "title": "🤖 Tanya AI Chat Kei",
        "components": [
            {
                "type": 1,
                "components": [{
                    "type": 4,
                    "custom_id": "prompt",
                    "label": "Pertanyaan atau obrolan untuk Kei AI",
                    "style": 2,
                    "min_length": 1,
                    "max_length": 1800,
                    "placeholder": "Contoh: Rekomendasiin lagu chill yang mirip sama lagu sekarang dong...",
                    "required": true
                }]
            }
        ]
    })
}

pub fn build_ai_notice_card(state: &AppState) -> Value {
    let notice = match ai::ready_state(state) {
        AiReadyState::NoApiKey => ai::AI_DEV_NOTICE,
        AiReadyState::Disabled => ai::AI_DISABLED_NOTICE,
        AiReadyState::Ready => "🟢 AI Chat aktif! Gunakan `/ask`, `/ai`, atau tag `@Bot <pesan>`.",
    };
    json!({
        "embeds": [{
            "title": "🤖 AI Chat",
            "color": 0xF1C40Fu32,
            "description": format!("{notice}\n\nKlik tombol di bawah untuk membuka Menu AI atau menu Voice / Music Bot.")
        }],
        "components": [{
            "type": 1,
            "components": [
                { "type": 2, "style": 1, "label": "🤖 Menu AI", "custom_id": "ai:refresh" },
                { "type": 2, "style": 2, "label": "📖 Semua Menu", "custom_id": "menu:page:0" },
                { "type": 2, "style": 2, "label": "🎛️ Voice", "custom_id": "voice:refresh" },
                { "type": 2, "style": 2, "label": "🎵 Music", "custom_id": "mp:refresh" }
            ]
        }]
    })
}
