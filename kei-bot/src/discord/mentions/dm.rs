use std::sync::Arc;

use reqwest::Client;
use serde_json::{json, Value};

use crate::{
    ai::split_discord_chunks,
    discord::{
        admin::handle_owner_avatar_message,
        ai::{display_name_from_msg, handle_ai_dm_message, handle_ai_mention},
        media_cmd::handle_media_mention,
        panels_extra::{build_info_panel, build_settings_panel},
        rest::{open_dm_channel, send_channel_message_checked, send_channel_reply},
        ui_embeds::build_menu_hub,
    },
    state::AppState,
};

#[derive(Debug, PartialEq, Eq)]
enum DmSendTarget {
    Channel(u64),
    User(u64),
    ChannelOrUser(u64),
}

fn parse_snowflake_id(raw: &str) -> Option<u64> {
    if !(15..=22).contains(&raw.len()) || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    raw.parse::<u64>().ok().filter(|&id| id > 0)
}

fn split_first_token(input: &str) -> Option<(&str, &str)> {
    let trimmed = input.trim();
    let ws = trimmed.find(char::is_whitespace)?;
    Some((&trimmed[..ws], trimmed[ws..].trim_start()))
}

fn parse_dm_send_command(cleaned: &str) -> Option<(DmSendTarget, &str)> {
    let (cmd1_raw, after_cmd1) = split_first_token(cleaned)?;
    let cmd1 = cmd1_raw.to_ascii_lowercase();

    let (cmd, has_dm_prefix, after_cmd) = if cmd1 == "dm" {
        if let Some((cmd2_raw, after_cmd2)) = split_first_token(after_cmd1) {
            let cmd2 = cmd2_raw.to_ascii_lowercase();
            if matches!(cmd2.as_str(), "send" | "say" | "kirim") {
                (cmd2, true, after_cmd2)
            } else {
                (cmd1, true, after_cmd1)
            }
        } else {
            (cmd1, true, after_cmd1)
        }
    } else if matches!(cmd1.as_str(), "send" | "say" | "kirim") {
        (cmd1, false, after_cmd1)
    } else {
        return None;
    };

    let (raw_target, body) = match after_cmd.find(char::is_whitespace) {
        Some(ws2) => (&after_cmd[..ws2], after_cmd[ws2..].trim()),
        None => (after_cmd, ""),
    };

    let token = raw_target.trim();
    let target = if let Some(inner) = token.strip_prefix("<#").and_then(|s| s.strip_suffix('>')) {
        if cmd == "dm" {
            return None;
        }
        DmSendTarget::Channel(parse_snowflake_id(inner)?)
    } else if let Some(inner) = token
        .strip_prefix("<@!")
        .or_else(|| token.strip_prefix("<@"))
        .and_then(|s| s.strip_suffix('>'))
    {
        DmSendTarget::User(parse_snowflake_id(inner)?)
    } else {
        let id = parse_snowflake_id(token)?;
        if cmd == "dm" {
            DmSendTarget::User(id)
        } else if has_dm_prefix {
            DmSendTarget::ChannelOrUser(id)
        } else {
            DmSendTarget::Channel(id)
        }
    };

    Some((target, body))
}

async fn send_chunked_to_channel(
    http: &Client,
    state: &AppState,
    target_channel_id: u64,
    chunks: &[String],
) -> Result<(), String> {
    for chunk in chunks {
        let payload = json!({
            "content": chunk,
            "allowed_mentions": { "parse": ["users"] }
        });
        send_channel_message_checked(http, state, target_channel_id, payload).await?;
    }
    Ok(())
}

async fn handle_owner_dm_send_command(
    http: &Client,
    state: &AppState,
    msg: &Value,
    dm_channel_id: &str,
    author_id: Option<u64>,
    author_name: &str,
    cleaned: &str,
) -> bool {
    let Some((target, body)) = parse_dm_send_command(cleaned) else {
        return false;
    };

    if !state.is_bot_owner(author_id) {
        send_channel_reply(
            http,
            state,
            dm_channel_id,
            None,
            json!({ "content": "🔒 Perintah kirim pesan ke channel/user dari DM hanya untuk **Owner Bot**." }),
        )
        .await;
        return true;
    }

    let text = if !body.is_empty() {
        body.to_string()
    } else if let Some(ref_text) = msg
        .pointer("/referenced_message/content")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        ref_text.to_string()
    } else {
        send_channel_reply(
            http,
            state,
            dm_channel_id,
            None,
            json!({
                "content": "⚠️ Masukkan isi pesan setelah ID tujuan.\nContoh:\n• Ke channel: `send 123456789012345678 Halo semuanya!`\n• Ke DM user: `dm 123456789012345678 Halo!`\n*(Atau reply pesan lalu ketik `send <channel_id>` / `dm <user_id>`)*."
            }),
        )
        .await;
        return true;
    };

    let chunks = split_discord_chunks(&text, 1950);
    let total_chunks = chunks.len();

    let resolved_ack = match target {
        DmSendTarget::Channel(cid) => {
            if let Err(err) = send_chunked_to_channel(http, state, cid, &chunks).await {
                send_channel_reply(http, state, dm_channel_id, None, json!({ "content": err }))
                    .await;
                return true;
            }
            state.log(format!(
                "[Owner DM] {author_name} sent {total_chunks} message(s) to ch={cid}"
            ));
            if total_chunks > 1 {
                format!("✅ Pesan terkirim ke <#{cid}> (`{cid}`, {total_chunks} bagian).")
            } else {
                format!("✅ Pesan terkirim ke <#{cid}> (`{cid}`).")
            }
        }
        DmSendTarget::User(uid) => {
            let dm_ch = match open_dm_channel(http, state, uid).await {
                Ok(cid) => cid,
                Err(err) => {
                    send_channel_reply(
                        http,
                        state,
                        dm_channel_id,
                        None,
                        json!({ "content": err }),
                    )
                    .await;
                    return true;
                }
            };
            if let Err(err) = send_chunked_to_channel(http, state, dm_ch, &chunks).await {
                send_channel_reply(http, state, dm_channel_id, None, json!({ "content": err }))
                    .await;
                return true;
            }
            state.log(format!(
                "[Owner DM] {author_name} sent {total_chunks} DM(s) to user={uid}"
            ));
            if total_chunks > 1 {
                format!("✅ DM terkirim ke <@{uid}> (`{uid}`, {total_chunks} bagian).")
            } else {
                format!("✅ DM terkirim ke <@{uid}> (`{uid}`).")
            }
        }
        DmSendTarget::ChannelOrUser(id) => {
            match send_chunked_to_channel(http, state, id, &chunks).await {
                Ok(()) => {
                    state.log(format!(
                        "[Owner DM] {author_name} sent {total_chunks} message(s) to ch={id}"
                    ));
                    if total_chunks > 1 {
                        format!("✅ Pesan terkirim ke <#{id}> (`{id}`, {total_chunks} bagian).")
                    } else {
                        format!("✅ Pesan terkirim ke <#{id}> (`{id}`).")
                    }
                }
                Err(ch_err) if ch_err.starts_with("❌ Channel ") => {
                    let dm_ch = match open_dm_channel(http, state, id).await {
                        Ok(cid) => cid,
                        Err(_) => {
                            send_channel_reply(
                                http,
                                state,
                                dm_channel_id,
                                None,
                                json!({
                                    "content": format!("❌ ID `{id}` tidak ditemukan sebagai channel maupun user yang bisa di-DM.")
                                }),
                            )
                            .await;
                            return true;
                        }
                    };
                    if let Err(err) = send_chunked_to_channel(http, state, dm_ch, &chunks).await {
                        send_channel_reply(
                            http,
                            state,
                            dm_channel_id,
                            None,
                            json!({ "content": err }),
                        )
                        .await;
                        return true;
                    }
                    state.log(format!(
                        "[Owner DM] {author_name} sent {total_chunks} DM(s) to user={id}"
                    ));
                    if total_chunks > 1 {
                        format!("✅ DM terkirim ke <@{id}> (`{id}`, {total_chunks} bagian).")
                    } else {
                        format!("✅ DM terkirim ke <@{id}> (`{id}`).")
                    }
                }
                Err(err) => {
                    send_channel_reply(
                        http,
                        state,
                        dm_channel_id,
                        None,
                        json!({ "content": err }),
                    )
                    .await;
                    return true;
                }
            }
        }
    };

    send_channel_reply(
        http,
        state,
        dm_channel_id,
        None,
        json!({ "content": resolved_ack }),
    )
    .await;
    true
}

pub(super) async fn handle_dm_message(
    http: &Client,
    state: &Arc<AppState>,
    msg: &Value,
    channel_id: &str,
    channel_id_u64: u64,
    cleaned: &str,
) {
    if !state.is_dm_enabled() {
        return;
    }
    let author_id = msg
        .pointer("/author/id")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok());
    let author_name = display_name_from_msg(msg);
    let cleaned_lower = cleaned.to_ascii_lowercase();

    if cleaned.starts_with("//") {
        return;
    }
    if handle_ai_mention(
        http,
        state,
        msg,
        channel_id,
        channel_id_u64,
        None,
        author_id,
        &author_name,
        cleaned,
        &cleaned_lower,
    )
    .await
    {
        return;
    }
    if handle_media_mention(http, state, channel_id, None, &author_name, cleaned).await {
        return;
    }
    if handle_owner_avatar_message(
        http,
        state,
        channel_id,
        None,
        msg,
        &author_name,
        cleaned,
        &cleaned_lower,
    )
    .await
    {
        return;
    }
    if handle_owner_dm_send_command(
        http,
        state,
        msg,
        channel_id,
        author_id,
        &author_name,
        cleaned,
    )
    .await
    {
        return;
    }

    let dm_panel: Option<Value> = if matches!(
        cleaned_lower.as_str(),
        "help" | "list" | "menus" | "commands" | "menu"
    ) {
        Some(build_menu_hub(state, 0))
    } else if matches!(cleaned_lower.as_str(), "info" | "stats" | "about" | "invite") {
        Some(build_info_panel(state))
    } else if matches!(cleaned_lower.as_str(), "settings" | "setting" | "config") {
        if state.is_bot_owner(author_id) {
            Some(build_settings_panel(state))
        } else {
            Some(json!({ "content": "🔒 Pengaturan bot di DM hanya bisa dibuka oleh Owner Bot." }))
        }
    } else if cleaned_lower == "ping" {
        let ping_text = state
            .ping_ms()
            .map(|ms| format!("{ms} ms"))
            .unwrap_or_else(|| "measuring...".to_string());
        Some(json!({ "content": format!("🏓 Pong! `{ping_text}` (DM Mode aktif)") }))
    } else {
        None
    };

    if let Some(payload) = dm_panel {
        send_channel_reply(http, state, channel_id, None, payload).await;
        return;
    }

    if cleaned.is_empty() && !crate::ai_media::has_discord_media(msg) {
        return;
    }

    handle_ai_dm_message(
        http,
        state,
        msg,
        channel_id,
        channel_id_u64,
        author_id,
        &author_name,
        cleaned,
    )
    .await;
}

#[cfg(test)]
mod tests {
    use super::{parse_dm_send_command, DmSendTarget};

    #[test]
    fn parses_channel_and_user_dm_targets() {
        assert_eq!(
            parse_dm_send_command("send 123456789012345678 Halo Oci!"),
            Some((DmSendTarget::Channel(123456789012345678), "Halo Oci!"))
        );
        assert_eq!(
            parse_dm_send_command("SAY <#123456789012345678>\nBaris 1\nBaris 2"),
            Some((DmSendTarget::Channel(123456789012345678), "Baris 1\nBaris 2"))
        );
        assert_eq!(
            parse_dm_send_command("kirim 123456789012345678"),
            Some((DmSendTarget::Channel(123456789012345678), ""))
        );
        assert_eq!(
            parse_dm_send_command("dm 987654321098765432 Semangat ya!"),
            Some((DmSendTarget::User(987654321098765432), "Semangat ya!"))
        );
        assert_eq!(
            parse_dm_send_command("send <@!987654321098765432> Halo"),
            Some((DmSendTarget::User(987654321098765432), "Halo"))
        );
        assert_eq!(
            parse_dm_send_command("DM send 785832797327065108 hai"),
            Some((DmSendTarget::ChannelOrUser(785832797327065108), "hai"))
        );
    }

    #[test]
    fn ignores_natural_chat_and_mismatched_channel_dm() {
        assert_eq!(parse_dm_send_command("say hello to oci"), None);
        assert_eq!(parse_dm_send_command("dm me later"), None);
        assert_eq!(parse_dm_send_command("dm <#123456789012345678> hi"), None);
        assert_eq!(parse_dm_send_command("send 12345 short"), None);
        assert_eq!(parse_dm_send_command("send"), None);
    }
}
