use std::sync::Arc;

use reqwest::Client;
use serde_json::{json, Value};

use crate::{
    discord::{
        admin::handle_owner_avatar_message,
        ai::{display_name_from_msg, handle_ai_dm_message, handle_ai_mention},
        media_cmd::handle_media_mention,
        panels_extra::{build_info_panel, build_settings_panel},
        rest::{
            open_dm_channel, send_channel_reply, send_channel_reply_with_file,
            send_chunked_text_checked,
        },
        ui_embeds::{build_menu_hub, MENU_BANNER_BYTES, MENU_BANNER_FILENAME},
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
        if let Some((cmd2_raw, after_cmd2)) = split_first_token(after_cmd1) {
            if cmd2_raw.eq_ignore_ascii_case("dm") {
                ("dm".to_string(), true, after_cmd2)
            } else {
                (cmd1, false, after_cmd1)
            }
        } else {
            (cmd1, false, after_cmd1)
        }
    } else {
        return None;
    };

    let (raw_target, body) = match after_cmd.find(char::is_whitespace) {
        Some(ws2) => (&after_cmd[..ws2], after_cmd[ws2..].trim()),
        None => (after_cmd, ""),
    };

    let token = raw_target.trim();
    let target = if let Some(cid_str) = token
        .split("discord.com/channels/")
        .nth(1)
        .and_then(|rest| rest.split('/').nth(1))
        .map(|s| s.split(['?', '#']).next().unwrap_or(s))
    {
        if cmd == "dm" {
            return None;
        }
        DmSendTarget::Channel(parse_snowflake_id(cid_str)?)
    } else if let Some(inner) = token.strip_prefix("<#").and_then(|s| s.strip_suffix('>')) {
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

    let resolved_ack = match target {
        DmSendTarget::Channel(cid) => {
            let total_chunks = match send_chunked_text_checked(http, state, cid, &text).await {
                Ok(n) => n,
                Err(err) => {
                    send_channel_reply(http, state, dm_channel_id, None, json!({ "content": err }))
                        .await;
                    return true;
                }
            };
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
            let total_chunks = match send_chunked_text_checked(http, state, dm_ch, &text).await {
                Ok(n) => n,
                Err(err) => {
                    send_channel_reply(http, state, dm_channel_id, None, json!({ "content": err }))
                        .await;
                    return true;
                }
            };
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
            match send_chunked_text_checked(http, state, id, &text).await {
                Ok(total_chunks) => {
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
                    let total_chunks =
                        match send_chunked_text_checked(http, state, dm_ch, &text).await {
                            Ok(n) => n,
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

    if matches!(
        cleaned_lower.as_str(),
        "help" | "list" | "menus" | "commands" | "menu"
    ) {
        let _ = send_channel_reply_with_file(
            http,
            state,
            channel_id,
            None,
            build_menu_hub(state, 0),
            MENU_BANNER_FILENAME,
            MENU_BANNER_BYTES.to_vec(),
        )
        .await;
        return;
    }

    let dm_panel: Option<Value> = if matches!(cleaned_lower.as_str(), "info" | "stats" | "about" | "invite") {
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
        assert_eq!(
            parse_dm_send_command("send dm 785832797327065108 hai"),
            Some((DmSendTarget::User(785832797327065108), "hai"))
        );
        assert_eq!(
            parse_dm_send_command(
                "send https://discord.com/channels/111111111111111111/222222222222222222 Halo"
            ),
            Some((DmSendTarget::Channel(222222222222222222), "Halo"))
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
