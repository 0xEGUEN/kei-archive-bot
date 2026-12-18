use std::{sync::Arc, time::Duration};

use reqwest::Client;
use serde_json::{json, Value};

use crate::{
    discord::{
        ai::display_name_from_msg,
        rest::{
            edit_original_interaction, ensure_voice_for_play, send_channel_reply,
            send_interaction_callback, DISCORD_API,
        },
        ui_embeds::bot_author,
    },
    games::{
        bomb::{BombGuessOutcome, BombRound, BOMB_WIN_POINTS},
        music_quiz::{start_music_quiz_round, MusicQuizRound, MUSIC_QUIZ_BASE_POINTS},
        scramble::{pick_scramble_round, ScrambleRound},
        trivia::{generate_ai_trivia, pick_offline_trivia, TriviaRound, TRIVIA_BASE_POINTS},
        ActiveGame, GameKind,
    },
    state::{AppState, MusicCommand},
};

const OPTION_LETTERS: [&str; 4] = ["A", "B", "C", "D"];

async fn reply_ephemeral(http: &Client, id: &str, token: &str, msg: &str) {
    let _ = send_interaction_callback(
        http,
        id,
        token,
        json!({ "type": 4, "data": { "content": msg, "flags": 64 } }),
    )
    .await;
}

async fn patch_game_message(
    http: &Client,
    state: &AppState,
    channel_id: u64,
    message_id: u64,
    payload: Value,
) {
    let url = format!("{DISCORD_API}/channels/{channel_id}/messages/{message_id}");
    let _ = tokio::time::timeout(
        Duration::from_secs(5),
        http.patch(&url)
            .header("Authorization", format!("Bot {}", state.config.token))
            .json(&payload)
            .send(),
    )
    .await;
}

fn interaction_channel_and_msg(interaction: &Value) -> (u64, Option<u64>) {
    let ch = interaction
        .get("channel_id")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    let mid = interaction
        .pointer("/message/id")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok());
    (ch, mid)
}

pub fn build_game_hub(state: &AppState, guild_id: u64) -> Value {
    let top3 = state
        .games
        .read()
        .map(|g| g.guild_leaderboard(guild_id, 3))
        .unwrap_or_default();

    let podium = if top3.is_empty() {
        "*Belum ada skor di server ini — jadilah juara pertama!*".to_string()
    } else {
        let medals = ["🥇", "🥈", "🥉"];
        top3.iter()
            .enumerate()
            .map(|(i, p)| {
                format!(
                    "{} <@{}> — **`{} poin`** *(Menang: {}, Best Streak: 🔥{})*",
                    medals[i], p.user_id, p.points, p.wins, p.best_streak
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    let ai_tag = if state.config.ai.api_key.is_some() {
        "*(+ Soal AI Tak Terbatas!)*"
    } else {
        "*(40+ Soal Offline)*"
    };

    json!({
        "embeds": [{
            "author": bot_author(state, "PARTY & BRAIN GAME CENTER"),
            "title": "🎮 Menu Game Party & Otak",
            "color": 0x9B59B6u32,
            "description": "Main bareng satu channel tanpa spam command! Pilih game di tombol bawah, kumpulkan **Poin & Win Streak**, dan rebut posisi **#1 Leaderboard Server**.",
            "fields": [
                {
                    "name": "❓ Kuis Trivia Pilihan Ganda",
                    "value": format!("Adu cepat klik A/B/C/D! Kategori Anime, Gaming, Umum & Sains {ai_tag} — **`+{TRIVIA_BASE_POINTS} poin`**"),
                    "inline": false
                },
                {
                    "name": "💣 Bom Angka (1–100)",
                    "value": format!("Gantian tebak angka (ketik langsung di chat atau klik tombol) buat nyempitin rentang sampai ada yang meledak! — **`+{BOMB_WIN_POINTS} poin`**"),
                    "inline": false
                },
                {
                    "name": "🔤 Tebak Kata Acak (Word Scramble)",
                    "value": "Susun huruf acak dari petunjuk (Indonesia, Anime, Gaming, Tech). Jawab langsung di chat atau tombol Jawab! — **`+30 poin`**",
                    "inline": false
                },
                {
                    "name": "🎵 Tebak Lagu (Music Quiz)",
                    "value": format!("Bot putar cuplikan lagu di Voice Channel (judul disamarkan anti-contek!), adu cepat tebak judulnya! — **`+{MUSIC_QUIZ_BASE_POINTS} poin`**"),
                    "inline": false
                },
                {
                    "name": "🏆 Top 3 Server Saat Ini",
                    "value": podium,
                    "inline": false
                }
            ],
            "footer": { "text": "Pakai /game atau @Bot game • Bonus +5 poin per Win Streak (maks +25)" }
        }],
        "components": [
            {
                "type": 1,
                "components": [
                    { "type": 2, "style": 1, "label": "❓ Trivia", "custom_id": "gm:start:trivia:random" },
                    { "type": 2, "style": 4, "label": "💣 Bom Angka", "custom_id": "gm:start:bomb" },
                    { "type": 2, "style": 3, "label": "🔤 Tebak Kata", "custom_id": "gm:start:scramble" },
                    { "type": 2, "style": 1, "label": "🎵 Tebak Lagu", "custom_id": "gm:start:music" }
                ]
            },
            {
                "type": 1,
                "components": [{
                    "type": 3,
                    "custom_id": "gm:pick_trivia",
                    "placeholder": "❓ Atau pilih kategori Kuis Trivia tertentu...",
                    "options": [
                        { "label": "🎲 Acak (Semua Kategori)", "value": "random", "description": "Campuran Anime, Gaming, Umum & Sains" },
                        { "label": "🎌 Anime & Budaya Jepang", "value": "anime", "description": "Soal seputar anime populer & Blue Archive" },
                        { "label": "🎮 Gaming", "value": "gaming", "description": "Minecraft, Valorant, Genshin, Elden Ring, dll." },
                        { "label": "🌍 Pengetahuan Umum", "value": "umum", "description": "Geografi, budaya Indonesia, & fakta dunia" },
                        { "label": "🔬 Sains & Teknologi", "value": "sains", "description": "Fisika, astronomi, & dunia komputer" },
                        { "label": "🤖 Soal AI Tak Terbatas", "value": "ai", "description": "Generate soal trivia baru otomatis pakai AI" }
                    ]
                }]
            },
            {
                "type": 1,
                "components": [
                    { "type": 2, "style": 2, "label": "🏆 Leaderboard", "custom_id": "gm:lb" },
                    { "type": 2, "style": 2, "label": "📊 Statistik Saya", "custom_id": "gm:me" },
                    { "type": 2, "style": 2, "label": "📖 Menu Utama", "custom_id": "menu:page:0" }
                ]
            }
        ]
    })
}

fn build_trivia_panel(
    state: &AppState,
    session_id: u64,
    r: &TriviaRound,
    revealed: bool,
) -> Value {
    let finished = revealed || r.solved_by.is_some();
    let badge = if r.from_ai {
        format!("🤖 AI Trivia • {}", r.category)
    } else {
        format!("❓ Trivia • {}", r.category)
    };

    let mut desc = format!("### {}\n\n", r.question);
    for (i, opt) in r.options.iter().enumerate() {
        let marker = if finished && i == r.correct_idx {
            "✅"
        } else {
            "▫️"
        };
        desc.push_str(&format!("{marker} **`{}.`** {opt}\n", OPTION_LETTERS[i]));
    }

    let color = if let Some((uid, _, earned, streak)) = &r.solved_by {
        desc.push_str(&format!(
            "\n🎉 **BENAR!** <@{uid}> menjawab paling cepat (**`+{earned} poin`** • Streak 🔥 `{streak}`)!\n> 💡 *{}*",
            r.explanation
        ));
        0x2ECC71u32
    } else if revealed {
        desc.push_str(&format!(
            "\n👁️ **Jawaban Benar:** **`{}. {}`**\n> 💡 *{}*",
            OPTION_LETTERS[r.correct_idx], r.options[r.correct_idx], r.explanation
        ));
        0x95A5A6u32
    } else {
        desc.push_str("\n⏱️ *Adu cepat 1 channel! Setiap member punya 1 kali kesempatan klik jawaban.*");
        0x5865F2u32
    };

    let answer_btns: Vec<Value> = (0..4)
        .map(|i| {
            let short: String = r.options[i].chars().take(28).collect();
            let style = if finished {
                if i == r.correct_idx { 3 } else { 2 }
            } else {
                1
            };
            json!({
                "type": 2,
                "style": style,
                "label": format!("{}. {short}", OPTION_LETTERS[i]),
                "custom_id": format!("gm:tr:{session_id}:{i}"),
                "disabled": finished
            })
        })
        .collect();

    let next_cat = if r.from_ai {
        "ai".to_string()
    } else {
        r.category.to_ascii_lowercase()
    };

    let row2 = if finished {
        json!({
            "type": 1,
            "components": [
                { "type": 2, "style": 3, "label": "⏭️ Soal Berikutnya", "custom_id": format!("gm:start:trivia:{next_cat}") },
                { "type": 2, "style": 1, "label": "🤖 Soal AI", "custom_id": "gm:start:trivia:ai" },
                { "type": 2, "style": 2, "label": "🏆 Leaderboard", "custom_id": "gm:lb" },
                { "type": 2, "style": 2, "label": "🎮 Game Hub", "custom_id": "gm:hub" }
            ]
        })
    } else {
        json!({
            "type": 1,
            "components": [
                { "type": 2, "style": 4, "label": "👁️ Menyerah / Lihat Jawaban", "custom_id": format!("gm:reveal:{session_id}") },
                { "type": 2, "style": 2, "label": "🎮 Game Hub", "custom_id": "gm:hub" }
            ]
        })
    };

    json!({
        "embeds": [{
            "author": bot_author(state, &badge),
            "color": color,
            "description": desc,
            "footer": { "text": format!("Salah coba: {} • Hadiah dasar +{TRIVIA_BASE_POINTS} poin (+bonus streak)", r.wrong_guesses) }
        }],
        "components": [
            { "type": 1, "components": answer_btns },
            row2
        ]
    })
}

fn build_bomb_panel(state: &AppState, session_id: u64, r: &BombRound) -> Value {
    let history_text = if r.history.is_empty() {
        "*Belum ada tebakan — siapa yang berani mulai duluan?*".to_string()
    } else {
        r.history.join("\n")
    };

    if let Some((victim_id, _)) = &r.exploded_by {
        let mut desc = format!(
            "## 💥 DUARRR!! BOM MELEDAK DI ANGKA `{}`!\n\n😵 <@{victim_id}> apes kena bom setelah `{}` giliran!",
            r.secret, r.turns
        );
        if let Some((win_id, _, earned, streak)) = &r.winner {
            desc.push_str(&format!(
                "\n🏆 **Clutch Trapper:** <@{win_id}> berhasil menjebak & menang **`+{earned} poin`** (Streak 🔥 `{streak}`)!"
            ));
        }
        return json!({
            "embeds": [{
                "author": bot_author(state, "BOM ANGKA (1–100)"),
                "color": 0xED4245u32,
                "description": desc,
                "fields": [
                    { "name": "📜 Riwayat Tebakan", "value": history_text, "inline": false }
                ],
                "footer": { "text": "Klik Main Lagi untuk ronde bom baru!" }
            }],
            "components": [{
                "type": 1,
                "components": [
                    { "type": 2, "style": 3, "label": "🔄 Main Lagi", "custom_id": "gm:start:bomb" },
                    { "type": 2, "style": 2, "label": "🏆 Leaderboard", "custom_id": "gm:lb" },
                    { "type": 2, "style": 2, "label": "🎮 Game Hub", "custom_id": "gm:hub" }
                ]
            }]
        });
    }

    let min_v = r.min_valid();
    let max_v = r.max_valid();
    let rem = r.remaining_numbers();
    let bar = r.danger_bar();
    let trap_alert = if rem == 1 {
        "\n⚠️ **TERJEBAK!! Tinggal 1 angka tersisa — pasti BOM!**"
    } else if rem <= 5 {
        "\n🔥 **TEGANG! Zona merah — hampir meledak!**"
    } else {
        ""
    };

    let desc = format!(
        "### Rentang Aman: **`{min_v}` — `{max_v}`**\n{bar} *(sisa `{rem}` angka)*{trap_alert}\n\n💬 **Ketik angka langsung di chat channel ini**, klik tombol cepat, atau tekan **`🔢 Input Angka`**!"
    );

    let mut row1_btns: Vec<Value> = r
        .quick_picks()
        .into_iter()
        .map(|n| {
            json!({
                "type": 2,
                "style": if rem == 1 { 4 } else { 2 },
                "label": if rem == 1 { format!("💣 {n}") } else { format!("🎯 {n}") },
                "custom_id": format!("gm:bm:{session_id}:{n}")
            })
        })
        .collect();

    row1_btns.push(json!({
        "type": 2,
        "style": 1,
        "label": "🔢 Input Angka",
        "custom_id": format!("gm:bm_modal:{session_id}")
    }));

    json!({
        "embeds": [{
            "author": bot_author(state, "BOM ANGKA (1–100)"),
            "color": if rem <= 5 { 0xE67E22u32 } else { 0xF1C40Fu32 },
            "description": desc,
            "fields": [
                { "name": format!("📜 Riwayat ({} giliran)", r.turns), "value": history_text, "inline": false }
            ],
            "footer": { "text": "Jangan sampai menebak angka bom rahasia! Pemain terakhir yang menyempitkan rentang menang +30 poin." }
        }],
        "components": [
            { "type": 1, "components": row1_btns },
            {
                "type": 1,
                "components": [
                    { "type": 2, "style": 4, "label": "🏳️ Hentikan", "custom_id": format!("gm:stop:{session_id}") },
                    { "type": 2, "style": 2, "label": "🏆 Leaderboard", "custom_id": "gm:lb" },
                    { "type": 2, "style": 2, "label": "🎮 Game Hub", "custom_id": "gm:hub" }
                ]
            }
        ]
    })
}

fn build_scramble_panel(
    state: &AppState,
    session_id: u64,
    r: &ScrambleRound,
    revealed: bool,
) -> Value {
    let finished = revealed || r.solved_by.is_some();
    let header_tag = format!("🔤 TEBAK KATA ACAK • {}", r.category);

    let (desc, color) = if let Some((uid, _, earned, streak)) = &r.solved_by {
        (
            format!(
                "## ✅ `{}`\n\n🎉 <@{uid}> berhasil menebak dengan tepat (**`+{earned} poin`** • Streak 🔥 `{streak}`)!\n> 💡 *{}*",
                r.word, r.clue
            ),
            0x2ECC71u32,
        )
    } else if revealed {
        (
            format!(
                "## 👁️ `{}`\n\nKata yang benar adalah **`{}`**.\n> 💡 *{}*",
                r.word, r.word, r.clue
            ),
            0x95A5A6u32,
        )
    } else {
        let hint_line = if r.hints_used > 0 {
            format!("\n🔍 **Hint Huruf:** `{}`", r.masked_hint())
        } else {
            String::new()
        };
        (
            format!(
                "## `{}`\n\n📌 **Petunjuk:** *{}* (`{} huruf`){hint_line}\n\n💬 **Ketik jawabannya langsung di chat channel ini** atau klik tombol **`✍️ Jawab`**!",
                r.spaced_scrambled(),
                r.clue,
                r.word.chars().count()
            ),
            0x3498DBu32,
        )
    };

    let row = if finished {
        json!({
            "type": 1,
            "components": [
                { "type": 2, "style": 3, "label": "⏭️ Kata Berikutnya", "custom_id": "gm:start:scramble" },
                { "type": 2, "style": 2, "label": "🏆 Leaderboard", "custom_id": "gm:lb" },
                { "type": 2, "style": 2, "label": "🎮 Game Hub", "custom_id": "gm:hub" }
            ]
        })
    } else {
        json!({
            "type": 1,
            "components": [
                { "type": 2, "style": 1, "label": "✍️ Jawab", "custom_id": format!("gm:sc_modal:{session_id}") },
                {
                    "type": 2,
                    "style": 2,
                    "label": format!("💡 Hint ({}/{})", r.hints_used, r.max_hints()),
                    "custom_id": format!("gm:sc_hint:{session_id}"),
                    "disabled": !r.can_hint()
                },
                { "type": 2, "style": 4, "label": "👁️ Menyerah", "custom_id": format!("gm:reveal:{session_id}") },
                { "type": 2, "style": 2, "label": "🎮 Game Hub", "custom_id": "gm:hub" }
            ]
        })
    };

    json!({
        "embeds": [{
            "author": bot_author(state, &header_tag),
            "color": color,
            "description": desc,
            "footer": { "text": format!("Hadiah saat ini: +{} poin • Percobaan: {}", r.reward_points(), r.attempts) }
        }],
        "components": [row]
    })
}

fn build_music_quiz_panel(
    state: &AppState,
    session_id: u64,
    r: &MusicQuizRound,
    revealed: bool,
) -> Value {
    let finished = revealed || r.solved_by.is_some();

    let mut desc = if finished {
        format!(
            "### 💿 [{}]({})\n🎤 *{}*\n\n",
            r.real_title, r.real_url, r.real_author
        )
    } else {
        "### 🎧 Lagu sedang diputar di Voice Channel!\n*Dengarkan melodinya lalu adu cepat pilih judul lagu yang benar di bawah (judul di `/queue` & panel musik disamarkan anti-contek!)*\n\n".to_string()
    };

    for (i, opt) in r.options.iter().enumerate() {
        let icon = if finished && i == r.correct_idx { "✅" } else { "🎵" };
        desc.push_str(&format!("{icon} **`{}.`** {opt}\n", OPTION_LETTERS[i]));
    }

    let color = if let Some((uid, _, earned, streak)) = &r.solved_by {
        desc.push_str(&format!(
            "\n🎉 **TEPAT!** <@{uid}> menebak paling cepat (**`+{earned} poin`** • Streak 🔥 `{streak}`)!"
        ));
        0x1DB954u32
    } else if revealed {
        desc.push_str(&format!(
            "\n👁️ **Jawaban Benar:** **`{}. {}`**",
            OPTION_LETTERS[r.correct_idx], r.real_title
        ));
        0x95A5A6u32
    } else {
        0x9B59B6u32
    };

    let make_btn = |i: usize| {
        let short: String = r.options[i].chars().take(68).collect();
        let style = if finished {
            if i == r.correct_idx { 3 } else { 2 }
        } else {
            1
        };
        json!({
            "type": 2,
            "style": style,
            "label": format!("{}. {short}", OPTION_LETTERS[i]),
            "custom_id": format!("gm:mq:{session_id}:{i}"),
            "disabled": finished
        })
    };

    let mut embed = json!({
        "author": bot_author(state, "TEBAK LAGU (MUSIC QUIZ)"),
        "color": color,
        "description": desc,
        "footer": { "text": format!("Sumber: {} • Salah coba: {} • Hadiah +{MUSIC_QUIZ_BASE_POINTS} poin", r.source_pool, r.wrong_guesses) }
    });
    if finished {
        if let Some(ref thumb) = r.real_thumbnail {
            embed["thumbnail"] = json!({ "url": thumb });
        }
    }

    let ctrl_row = if finished {
        json!({
            "type": 1,
            "components": [
                { "type": 2, "style": 3, "label": "⏭️ Lagu Berikutnya", "custom_id": "gm:start:music" },
                { "type": 2, "style": 4, "label": "⏹️ Stop Musik", "custom_id": format!("gm:mq_stop:{session_id}") },
                { "type": 2, "style": 2, "label": "🏆 Leaderboard", "custom_id": "gm:lb" },
                { "type": 2, "style": 2, "label": "🎮 Game Hub", "custom_id": "gm:hub" }
            ]
        })
    } else {
        json!({
            "type": 1,
            "components": [
                { "type": 2, "style": 4, "label": "👁️ Menyerah / Reveal", "custom_id": format!("gm:reveal:{session_id}") },
                { "type": 2, "style": 2, "label": "⏹️ Stop Musik", "custom_id": format!("gm:mq_stop:{session_id}") },
                { "type": 2, "style": 2, "label": "🎮 Game Hub", "custom_id": "gm:hub" }
            ]
        })
    };

    json!({
        "embeds": [embed],
        "components": [
            { "type": 1, "components": [make_btn(0), make_btn(1)] },
            { "type": 1, "components": [make_btn(2), make_btn(3)] },
            ctrl_row
        ]
    })
}

pub fn build_leaderboard_panel(state: &AppState, guild_id: u64) -> Value {
    let board = state
        .games
        .read()
        .map(|g| g.guild_leaderboard(guild_id, 10))
        .unwrap_or_default();

    let desc = if board.is_empty() {
        "Belum ada pemain di leaderboard server ini.\nMainkan **Trivia**, **Bom Angka**, **Tebak Kata**, atau **Tebak Lagu** lewat `/game`!".to_string()
    } else {
        board
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let rank = match i {
                    0 => "🥇".to_string(),
                    1 => "🥈".to_string(),
                    2 => "🥉".to_string(),
                    n => format!("`#{}`", n + 1),
                };
                format!(
                    "{rank} <@{}> — **`{} poin`** • Menang `{}` • Best 🔥`{}`\n> `❓{} • 💣{} • 🔤{} • 🎵{}`",
                    p.user_id,
                    p.points,
                    p.wins,
                    p.best_streak,
                    p.trivia_wins,
                    p.bomb_wins,
                    p.scramble_wins,
                    p.music_wins
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    json!({
        "embeds": [{
            "author": bot_author(state, "SERVER GAME LEADERBOARD"),
            "title": "🏆 Top 10 Pemain Party & Otak",
            "color": 0xF1C40Fu32,
            "description": desc,
            "footer": { "text": "Disimpan permanen di .bin/games.json • Menang beruntun dapat bonus streak!" }
        }],
        "components": [{
            "type": 1,
            "components": [
                { "type": 2, "style": 1, "label": "🎮 Game Hub", "custom_id": "gm:hub" },
                { "type": 2, "style": 2, "label": "📊 Statistik Saya", "custom_id": "gm:me" },
                { "type": 2, "style": 2, "label": "🔃 Refresh", "custom_id": "gm:lb" }
            ]
        }]
    })
}

fn build_player_stats_embed(state: &AppState, guild_id: u64, user_id: u64, username: &str) -> Value {
    let stats_opt = state
        .games
        .read()
        .ok()
        .and_then(|g| g.player_rank_and_stats(guild_id, user_id));

    match stats_opt {
        Some((rank, p)) => {
            let rank_str = if rank > 0 {
                format!("#{rank}")
            } else {
                "-".to_string()
            };
            json!({
                "embeds": [{
                    "author": bot_author(state, "STATISTIK PEMAIN"),
                    "title": format!("📊 Profil Game • {}", p.username),
                    "color": 0x5865F2u32,
                    "fields": [
                        { "name": "🏆 Peringkat", "value": format!("**`{rank_str}`**"), "inline": true },
                        { "name": "⭐ Total Poin", "value": format!("**`{}`**", p.points), "inline": true },
                        { "name": "🔥 Streak / Best", "value": format!("`{}` / `{}`", p.streak, p.best_streak), "inline": true },
                        { "name": "✅ Menang / Kalah", "value": format!("`{}` / `{}`", p.wins, p.losses), "inline": true },
                        {
                            "name": "🎯 Rincian Kemenangan",
                            "value": format!(
                                "❓ Trivia: `{}` • 💣 Bom: `{}` • 🔤 Kata: `{}` • 🎵 Lagu: `{}`",
                                p.trivia_wins, p.bomb_wins, p.scramble_wins, p.music_wins
                            ),
                            "inline": false
                        }
                    ]
                }],
                "flags": 64
            })
        }
        None => json!({
            "content": format!("📊 **{username}** belum punya catatan skor di server ini. Yuk mulai main dari `/game`!"),
            "flags": 64
        }),
    }
}

fn build_bomb_guess_modal(session_id: u64, min_v: u64, max_v: u64) -> Value {
    json!({
        "type": 9,
        "data": {
            "custom_id": format!("gm:bomb_submit:{session_id}"),
            "title": "💣 Tebak Bom Angka",
            "components": [{
                "type": 1,
                "components": [{
                    "type": 4,
                    "custom_id": "number",
                    "label": format!("Masukkan angka antara {min_v} sampai {max_v}"),
                    "style": 1,
                    "required": true,
                    "placeholder": format!("contoh: {}", (min_v + max_v) / 2)
                }]
            }]
        }
    })
}

fn build_scramble_answer_modal(session_id: u64, scrambled: &str) -> Value {
    json!({
        "type": 9,
        "data": {
            "custom_id": format!("gm:scramble_submit:{session_id}"),
            "title": "🔤 Jawab Tebak Kata Acak",
            "components": [{
                "type": 1,
                "components": [{
                    "type": 4,
                    "custom_id": "answer",
                    "label": format!("Susun huruf: {scrambled}").chars().take(45).collect::<String>(),
                    "style": 1,
                    "required": true,
                    "placeholder": "Ketik kata jawabanmu di sini..."
                }]
            }]
        }
    })
}

#[allow(clippy::too_many_arguments)]
pub async fn handle_game_slash(
    http: &Client,
    state: &Arc<AppState>,
    interaction: &Value,
    id: &str,
    token: &str,
    guild_id: Option<u64>,
    user_id: Option<u64>,
) {
    let Some(gid) = guild_id else {
        reply_ephemeral(http, id, token, "🎮 Menu `/game` hanya bisa dimainkan di dalam server Discord.").await;
        return;
    };
    let (ch_id, _) = interaction_channel_and_msg(interaction);
    let choice = interaction
        .pointer("/data/options/0/value")
        .and_then(Value::as_str)
        .unwrap_or("hub");

    match choice {
        "hub" => {
            let _ = send_interaction_callback(
                http,
                id,
                token,
                json!({ "type": 4, "data": build_game_hub(state, gid) }),
            )
            .await;
        }
        "leaderboard" => {
            let _ = send_interaction_callback(
                http,
                id,
                token,
                json!({ "type": 4, "data": build_leaderboard_panel(state, gid) }),
            )
            .await;
        }
        "bomb" => {
            if send_interaction_callback(http, id, token, json!({ "type": 5 }))
                .await
                .is_err()
            {
                return;
            }
            let app_id = state.application_id.read().ok().and_then(|g| *g).unwrap_or(0);
            let round = BombRound::new();
            let sid = state
                .games
                .write()
                .map(|mut g| g.start_session(gid, ch_id, None, ActiveGame::Bomb(round.clone())))
                .unwrap_or(1);
            if let Some((c, mid)) =
                edit_original_interaction(http, app_id, token, build_bomb_panel(state, sid, &round))
                    .await
            {
                if let Ok(mut g) = state.games.write() {
                    g.set_session_message_id(c, sid, mid);
                }
            }
        }
        "scramble" => {
            if send_interaction_callback(http, id, token, json!({ "type": 5 }))
                .await
                .is_err()
            {
                return;
            }
            let app_id = state.application_id.read().ok().and_then(|g| *g).unwrap_or(0);
            let round = pick_scramble_round();
            let sid = state
                .games
                .write()
                .map(|mut g| g.start_session(gid, ch_id, None, ActiveGame::Scramble(round.clone())))
                .unwrap_or(1);
            if let Some((c, mid)) = edit_original_interaction(
                http,
                app_id,
                token,
                build_scramble_panel(state, sid, &round, false),
            )
            .await
            {
                if let Ok(mut g) = state.games.write() {
                    g.set_session_message_id(c, sid, mid);
                }
            }
        }
        "trivia" | "trivia_ai" => {
            if send_interaction_callback(http, id, token, json!({ "type": 5 }))
                .await
                .is_err()
            {
                return;
            }
            let app_id = state.application_id.read().ok().and_then(|g| *g).unwrap_or(0);
            let round = if choice == "trivia_ai" {
                match generate_ai_trivia(http, state, None).await {
                    Some(r) => r,
                    None => pick_offline_trivia(None),
                }
            } else {
                pick_offline_trivia(None)
            };
            let sid = state
                .games
                .write()
                .map(|mut g| g.start_session(gid, ch_id, None, ActiveGame::Trivia(round.clone())))
                .unwrap_or(1);
            if let Some((c, mid)) = edit_original_interaction(
                http,
                app_id,
                token,
                build_trivia_panel(state, sid, &round, false),
            )
            .await
            {
                if let Ok(mut g) = state.games.write() {
                    g.set_session_message_id(c, sid, mid);
                }
            }
        }
        "music" => {
            if send_interaction_callback(http, id, token, json!({ "type": 5 }))
                .await
                .is_err()
            {
                return;
            }
            let app_id = state.application_id.read().ok().and_then(|g| *g).unwrap_or(0);
            ensure_voice_for_play(state, Some(gid), user_id);
            tokio::time::sleep(Duration::from_millis(250)).await;
            match start_music_quiz_round(http, state).await {
                Ok(round) => {
                    let sid = state
                        .games
                        .write()
                        .map(|mut g| {
                            g.start_session(gid, ch_id, None, ActiveGame::MusicQuiz(round.clone()))
                        })
                        .unwrap_or(1);
                    if let Some((c, mid)) = edit_original_interaction(
                        http,
                        app_id,
                        token,
                        build_music_quiz_panel(state, sid, &round, false),
                    )
                    .await
                    {
                        if let Ok(mut g) = state.games.write() {
                            g.set_session_message_id(c, sid, mid);
                        }
                    }
                }
                Err(err) => {
                    let _ = edit_original_interaction(
                        http,
                        app_id,
                        token,
                        json!({ "content": format!("❌ {err}") }),
                    )
                    .await;
                }
            }
        }
        _ => {
            let _ = send_interaction_callback(
                http,
                id,
                token,
                json!({ "type": 4, "data": build_game_hub(state, gid) }),
            )
            .await;
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn handle_game_component(
    http: &Client,
    state: &Arc<AppState>,
    interaction: &Value,
    id: &str,
    token: &str,
    guild_id: Option<u64>,
    user_id: Option<u64>,
    username: &str,
    custom_id: &str,
) {
    let Some(gid) = guild_id else {
        reply_ephemeral(http, id, token, "🎮 Game hanya tersedia di server.").await;
        return;
    };
    let uid = user_id.unwrap_or(0);
    let (ch_id, msg_id) = interaction_channel_and_msg(interaction);

    if custom_id == "gm:hub" {
        let _ = send_interaction_callback(
            http,
            id,
            token,
            json!({ "type": 7, "data": build_game_hub(state, gid) }),
        )
        .await;
        return;
    }

    if custom_id == "gm:lb" {
        let _ = send_interaction_callback(
            http,
            id,
            token,
            json!({ "type": 7, "data": build_leaderboard_panel(state, gid) }),
        )
        .await;
        return;
    }

    if custom_id == "gm:me" {
        let _ = send_interaction_callback(
            http,
            id,
            token,
            json!({ "type": 4, "data": build_player_stats_embed(state, gid, uid, username) }),
        )
        .await;
        return;
    }

    if custom_id == "gm:pick_trivia" {
        let cat = interaction
            .pointer("/data/values/0")
            .and_then(Value::as_str)
            .unwrap_or("random")
            .to_string();
        start_trivia_via_component(http, state, id, token, gid, ch_id, msg_id, &cat).await;
        return;
    }

    if let Some(cat) = custom_id.strip_prefix("gm:start:trivia:") {
        start_trivia_via_component(http, state, id, token, gid, ch_id, msg_id, cat).await;
        return;
    }

    if custom_id == "gm:start:bomb" {
        let round = BombRound::new();
        let sid = state
            .games
            .write()
            .map(|mut g| g.start_session(gid, ch_id, msg_id, ActiveGame::Bomb(round.clone())))
            .unwrap_or(1);
        let _ = send_interaction_callback(
            http,
            id,
            token,
            json!({ "type": 7, "data": build_bomb_panel(state, sid, &round) }),
        )
        .await;
        return;
    }

    if custom_id == "gm:start:scramble" {
        let round = pick_scramble_round();
        let sid = state
            .games
            .write()
            .map(|mut g| g.start_session(gid, ch_id, msg_id, ActiveGame::Scramble(round.clone())))
            .unwrap_or(1);
        let _ = send_interaction_callback(
            http,
            id,
            token,
            json!({ "type": 7, "data": build_scramble_panel(state, sid, &round, false) }),
        )
        .await;
        return;
    }

    if custom_id == "gm:start:music" {
        // Defer update (`type: 6`) while resolving & starting Lavalink audio
        if send_interaction_callback(http, id, token, json!({ "type": 6 }))
            .await
            .is_err()
        {
            return;
        }
        let app_id = state.application_id.read().ok().and_then(|g| *g).unwrap_or(0);
        ensure_voice_for_play(state, Some(gid), user_id);
        tokio::time::sleep(Duration::from_millis(250)).await;
        match start_music_quiz_round(http, state).await {
            Ok(round) => {
                let sid = state
                    .games
                    .write()
                    .map(|mut g| {
                        g.start_session(gid, ch_id, msg_id, ActiveGame::MusicQuiz(round.clone()))
                    })
                    .unwrap_or(1);
                let _ = edit_original_interaction(
                    http,
                    app_id,
                    token,
                    build_music_quiz_panel(state, sid, &round, false),
                )
                .await;
            }
            Err(err) => {
                let _ = edit_original_interaction(
                    http,
                    app_id,
                    token,
                    json!({
                        "embeds": [{
                            "title": "🎵 Tebak Lagu — Butuh Voice Channel",
                            "color": 0xE67E22u32,
                            "description": err
                        }],
                        "components": [{
                            "type": 1,
                            "components": [
                                { "type": 2, "style": 1, "label": "🔄 Coba Lagi", "custom_id": "gm:start:music" },
                                { "type": 2, "style": 2, "label": "🎮 Game Hub", "custom_id": "gm:hub" }
                            ]
                        }]
                    }),
                )
                .await;
            }
        }
        return;
    }

    // Trivia answer button: gm:tr:{sid}:{idx}
    if let Some(rest) = custom_id.strip_prefix("gm:tr:") {
        let parts: Vec<&str> = rest.split(':').collect();
        let (Some(sid), Some(pick)) = (
            parts.first().and_then(|s| s.parse::<u64>().ok()),
            parts.get(1).and_then(|s| s.parse::<usize>().ok()),
        ) else {
            return;
        };

        enum TrResult {
            Expired,
            AlreadyTried,
            Wrong(TriviaRound),
            Won(TriviaRound),
        }

        let res = {
            let Ok(mut store) = state.games.write() else {
                return;
            };
            let valid = store
                .get_session(ch_id)
                .is_some_and(|s| s.id == sid && matches!(s.game, ActiveGame::Trivia(_)));
            if !valid {
                TrResult::Expired
            } else {
                let already_solved_or_tried = store.get_session(ch_id).map(|s| {
                    if let ActiveGame::Trivia(ref r) = s.game {
                        (r.solved_by.is_some(), r.attempted_users.contains(&uid))
                    } else {
                        (true, true)
                    }
                });
                match already_solved_or_tried {
                    Some((true, _)) => TrResult::Expired,
                    Some((false, true)) => TrResult::AlreadyTried,
                    _ => {
                        let is_correct = store
                            .get_session_mut(ch_id)
                            .map(|s| {
                                if let ActiveGame::Trivia(ref mut r) = s.game {
                                    r.attempted_users.insert(uid);
                                    if pick == r.correct_idx {
                                        true
                                    } else {
                                        r.wrong_guesses += 1;
                                        false
                                    }
                                } else {
                                    false
                                }
                            })
                            .unwrap_or(false);

                        if is_correct {
                            let (earned, _, streak) = store.record_win(
                                gid,
                                uid,
                                username,
                                GameKind::Trivia,
                                TRIVIA_BASE_POINTS,
                            );
                            match store.get_session_mut(ch_id).and_then(|s| match &mut s.game {
                                ActiveGame::Trivia(r) => {
                                    r.solved_by = Some((uid, username.to_string(), earned, streak));
                                    Some(r.clone())
                                }
                                _ => None,
                            }) {
                                Some(round_snap) => TrResult::Won(round_snap),
                                None => TrResult::Expired,
                            }
                        } else {
                            store.record_loss(gid, uid, username);
                            match store.get_session(ch_id).and_then(|s| match &s.game {
                                ActiveGame::Trivia(r) => Some(r.clone()),
                                _ => None,
                            }) {
                                Some(round_snap) => TrResult::Wrong(round_snap),
                                None => TrResult::Expired,
                            }
                        }
                    }
                }
            }
        };

        match res {
            TrResult::Expired => {
                reply_ephemeral(http, id, token, "⏱️ Soal ini sudah selesai atau kedaluwarsa.").await;
            }
            TrResult::AlreadyTried => {
                reply_ephemeral(http, id, token, "⚠️ Kamu sudah mencoba menjawab soal ini — tunggu pemain lain atau klik **Menyerah**!").await;
            }
            TrResult::Wrong(r) => {
                reply_ephemeral(http, id, token, "❌ Jawabanmu kurang tepat! Coba lagi di soal berikutnya ya.").await;
                if let Some(mid) = msg_id {
                    patch_game_message(http, state, ch_id, mid, build_trivia_panel(state, sid, &r, false)).await;
                }
            }
            TrResult::Won(r) => {
                let _ = send_interaction_callback(
                    http,
                    id,
                    token,
                    json!({ "type": 7, "data": build_trivia_panel(state, sid, &r, false) }),
                )
                .await;
            }
        }
        return;
    }

    // Music Quiz answer button: gm:mq:{sid}:{idx}
    if let Some(rest) = custom_id.strip_prefix("gm:mq:") {
        let parts: Vec<&str> = rest.split(':').collect();
        let (Some(sid), Some(pick)) = (
            parts.first().and_then(|s| s.parse::<u64>().ok()),
            parts.get(1).and_then(|s| s.parse::<usize>().ok()),
        ) else {
            return;
        };

        enum MqResult {
            Expired,
            AlreadyTried,
            Wrong(MusicQuizRound),
            Won(MusicQuizRound),
        }

        let res = {
            let Ok(mut store) = state.games.write() else {
                return;
            };
            let valid = store
                .get_session(ch_id)
                .is_some_and(|s| s.id == sid && matches!(s.game, ActiveGame::MusicQuiz(_)));
            if !valid {
                MqResult::Expired
            } else {
                let st_flags = store.get_session(ch_id).map(|s| {
                    if let ActiveGame::MusicQuiz(ref r) = s.game {
                        (r.solved_by.is_some(), r.attempted_users.contains(&uid))
                    } else {
                        (true, true)
                    }
                });
                match st_flags {
                    Some((true, _)) => MqResult::Expired,
                    Some((false, true)) => MqResult::AlreadyTried,
                    _ => {
                        let is_correct = store
                            .get_session_mut(ch_id)
                            .map(|s| {
                                if let ActiveGame::MusicQuiz(ref mut r) = s.game {
                                    r.attempted_users.insert(uid);
                                    if pick == r.correct_idx {
                                        true
                                    } else {
                                        r.wrong_guesses += 1;
                                        false
                                    }
                                } else {
                                    false
                                }
                            })
                            .unwrap_or(false);

                        if is_correct {
                            let (earned, _, streak) = store.record_win(
                                gid,
                                uid,
                                username,
                                GameKind::MusicQuiz,
                                MUSIC_QUIZ_BASE_POINTS,
                            );
                            match store.get_session_mut(ch_id).and_then(|s| match &mut s.game {
                                ActiveGame::MusicQuiz(r) => {
                                    r.solved_by = Some((uid, username.to_string(), earned, streak));
                                    Some(r.clone())
                                }
                                _ => None,
                            }) {
                                Some(snap) => MqResult::Won(snap),
                                None => MqResult::Expired,
                            }
                        } else {
                            store.record_loss(gid, uid, username);
                            match store.get_session(ch_id).and_then(|s| match &s.game {
                                ActiveGame::MusicQuiz(r) => Some(r.clone()),
                                _ => None,
                            }) {
                                Some(snap) => MqResult::Wrong(snap),
                                None => MqResult::Expired,
                            }
                        }
                    }
                }
            }
        };

        match res {
            MqResult::Expired => {
                reply_ephemeral(http, id, token, "⏱️ Ronde Tebak Lagu ini sudah selesai.").await;
            }
            MqResult::AlreadyTried => {
                reply_ephemeral(http, id, token, "⚠️ Kamu sudah menebak di ronde lagu ini — tunggu pemain lain atau klik **Reveal**!").await;
            }
            MqResult::Wrong(r) => {
                reply_ephemeral(http, id, token, "❌ Salah judul! Dengarkan lagi buat lagu berikutnya.").await;
                if let Some(mid) = msg_id {
                    patch_game_message(http, state, ch_id, mid, build_music_quiz_panel(state, sid, &r, false)).await;
                }
            }
            MqResult::Won(r) => {
                let _ = send_interaction_callback(
                    http,
                    id,
                    token,
                    json!({ "type": 7, "data": build_music_quiz_panel(state, sid, &r, false) }),
                )
                .await;
            }
        }
        return;
    }

    // Stop music quiz playback
    if let Some(sid_str) = custom_id.strip_prefix("gm:mq_stop:") {
        let Ok(sid) = sid_str.parse::<u64>() else {
            return;
        };
        let is_active_mq = state
            .games
            .read()
            .map(|store| {
                store
                    .get_session(ch_id)
                    .is_some_and(|s| s.id == sid && matches!(s.game, ActiveGame::MusicQuiz(_)))
            })
            .unwrap_or(false);
        if !is_active_mq {
            reply_ephemeral(http, id, token, "⏹️ Sesi Tebak Lagu ini sudah selesai atau tidak aktif.").await;
            return;
        }
        state.send_music(MusicCommand::Stop);
        if let Ok(mut store) = state.games.write() {
            if store.get_session(ch_id).is_some_and(|s| s.id == sid) {
                store.remove_session(ch_id);
            }
        }
        let _ = send_interaction_callback(
            http,
            id,
            token,
            json!({ "type": 7, "data": build_game_hub(state, gid) }),
        )
        .await;
        return;
    }

    // Bom Angka quick-pick button: gm:bm:{sid}:{num}
    if let Some(rest) = custom_id.strip_prefix("gm:bm:") {
        let parts: Vec<&str> = rest.split(':').collect();
        let (Some(sid), Some(guess)) = (
            parts.first().and_then(|s| s.parse::<u64>().ok()),
            parts.get(1).and_then(|s| s.parse::<u64>().ok()),
        ) else {
            return;
        };
        match apply_bomb_guess_and_score(state, gid, ch_id, sid, uid, username, guess) {
            Ok((round, _)) => {
                let _ = send_interaction_callback(
                    http,
                    id,
                    token,
                    json!({ "type": 7, "data": build_bomb_panel(state, sid, &round) }),
                )
                .await;
            }
            Err(err) => reply_ephemeral(http, id, token, &err).await,
        }
        return;
    }

    // Bom Angka input modal trigger: gm:bm_modal:{sid}
    if let Some(sid_str) = custom_id.strip_prefix("gm:bm_modal:") {
        let Ok(sid) = sid_str.parse::<u64>() else {
            return;
        };
        let bounds = state.games.read().ok().and_then(|g| {
            let s = g.get_session(ch_id)?;
            if s.id != sid {
                return None;
            }
            if let ActiveGame::Bomb(ref r) = s.game {
                if !r.is_finished() {
                    return Some((r.min_valid(), r.max_valid()));
                }
            }
            None
        });
        match bounds {
            Some((lo, hi)) => {
                let _ = send_interaction_callback(
                    http,
                    id,
                    token,
                    build_bomb_guess_modal(sid, lo, hi),
                )
                .await;
            }
            None => reply_ephemeral(http, id, token, "⏱️ Ronde Bom Angka ini sudah selesai.").await,
        }
        return;
    }

    // Scramble answer modal trigger: gm:sc_modal:{sid}
    if let Some(sid_str) = custom_id.strip_prefix("gm:sc_modal:") {
        let Ok(sid) = sid_str.parse::<u64>() else {
            return;
        };
        let scrambled_opt = state.games.read().ok().and_then(|g| {
            let s = g.get_session(ch_id)?;
            if s.id != sid {
                return None;
            }
            if let ActiveGame::Scramble(ref r) = s.game {
                if r.solved_by.is_none() {
                    return Some(r.spaced_scrambled());
                }
            }
            None
        });
        match scrambled_opt {
            Some(sc) => {
                let _ = send_interaction_callback(
                    http,
                    id,
                    token,
                    build_scramble_answer_modal(sid, &sc),
                )
                .await;
            }
            None => reply_ephemeral(http, id, token, "⏱️ Ronde Tebak Kata ini sudah selesai.").await,
        }
        return;
    }

    // Scramble hint button: gm:sc_hint:{sid}
    if let Some(sid_str) = custom_id.strip_prefix("gm:sc_hint:") {
        let Ok(sid) = sid_str.parse::<u64>() else {
            return;
        };
        let updated = state.games.write().ok().and_then(|mut g| {
            let s = g.get_session_mut(ch_id)?;
            if s.id != sid {
                return None;
            }
            if let ActiveGame::Scramble(ref mut r) = s.game {
                if r.can_hint() {
                    r.hints_used += 1;
                }
                return Some(r.clone());
            }
            None
        });
        match updated {
            Some(r) => {
                let _ = send_interaction_callback(
                    http,
                    id,
                    token,
                    json!({ "type": 7, "data": build_scramble_panel(state, sid, &r, false) }),
                )
                .await;
            }
            None => reply_ephemeral(http, id, token, "⏱️ Ronde Tebak Kata ini sudah selesai.").await,
        }
        return;
    }

    // Reveal / give up button: gm:reveal:{sid}
    if let Some(sid_str) = custom_id.strip_prefix("gm:reveal:") {
        let Ok(sid) = sid_str.parse::<u64>() else {
            return;
        };
        let removed = state.games.write().ok().and_then(|mut g| {
            let can_reveal = g.get_session(ch_id).is_some_and(|s| {
                s.id == sid
                    && match &s.game {
                        ActiveGame::Trivia(r) => r.solved_by.is_none(),
                        ActiveGame::Scramble(r) => r.solved_by.is_none(),
                        ActiveGame::MusicQuiz(r) => r.solved_by.is_none(),
                        ActiveGame::Bomb(r) => r.exploded_by.is_none(),
                    }
            });
            if can_reveal {
                g.remove_session(ch_id)
            } else {
                None
            }
        });
        match removed.map(|s| s.game) {
            Some(ActiveGame::Trivia(r)) => {
                let _ = send_interaction_callback(
                    http,
                    id,
                    token,
                    json!({ "type": 7, "data": build_trivia_panel(state, sid, &r, true) }),
                )
                .await;
            }
            Some(ActiveGame::Scramble(r)) => {
                let _ = send_interaction_callback(
                    http,
                    id,
                    token,
                    json!({ "type": 7, "data": build_scramble_panel(state, sid, &r, true) }),
                )
                .await;
            }
            Some(ActiveGame::MusicQuiz(r)) => {
                let _ = send_interaction_callback(
                    http,
                    id,
                    token,
                    json!({ "type": 7, "data": build_music_quiz_panel(state, sid, &r, true) }),
                )
                .await;
            }
            _ => reply_ephemeral(http, id, token, "⏱️ Sesi game ini sudah selesai.").await,
        }
        return;
    }

    // Stop generic active game
    if let Some(sid_str) = custom_id.strip_prefix("gm:stop:") {
        if let Ok(sid) = sid_str.parse::<u64>() {
            if let Ok(mut g) = state.games.write() {
                if g.get_session(ch_id).is_some_and(|s| s.id == sid) {
                    g.remove_session(ch_id);
                }
            }
        }
        let _ = send_interaction_callback(
            http,
            id,
            token,
            json!({ "type": 7, "data": build_game_hub(state, gid) }),
        )
        .await;
    }
}

#[allow(clippy::too_many_arguments)]
async fn start_trivia_via_component(
    http: &Client,
    state: &Arc<AppState>,
    id: &str,
    token: &str,
    guild_id: u64,
    ch_id: u64,
    msg_id: Option<u64>,
    cat: &str,
) {
    if cat == "ai" {
        if send_interaction_callback(http, id, token, json!({ "type": 6 }))
            .await
            .is_err()
        {
            return;
        }
        let app_id = state.application_id.read().ok().and_then(|g| *g).unwrap_or(0);
        let round = match generate_ai_trivia(http, state, None).await {
            Some(r) => r,
            None => pick_offline_trivia(None),
        };
        let sid = state
            .games
            .write()
            .map(|mut g| g.start_session(guild_id, ch_id, msg_id, ActiveGame::Trivia(round.clone())))
            .unwrap_or(1);
        let _ = edit_original_interaction(
            http,
            app_id,
            token,
            build_trivia_panel(state, sid, &round, false),
        )
        .await;
        return;
    }

    let round = pick_offline_trivia(Some(cat));
    let sid = state
        .games
        .write()
        .map(|mut g| g.start_session(guild_id, ch_id, msg_id, ActiveGame::Trivia(round.clone())))
        .unwrap_or(1);
    let _ = send_interaction_callback(
        http,
        id,
        token,
        json!({ "type": 7, "data": build_trivia_panel(state, sid, &round, false) }),
    )
    .await;
}

fn apply_bomb_guess_and_score(
    state: &AppState,
    guild_id: u64,
    channel_id: u64,
    sid: u64,
    user_id: u64,
    username: &str,
    guess: u64,
) -> Result<(BombRound, BombGuessOutcome), String> {
    let mut store = state
        .games
        .write()
        .map_err(|_| "Gagal mengakses state game.".to_string())?;
    let valid = store
        .get_session(channel_id)
        .is_some_and(|s| s.id == sid && matches!(s.game, ActiveGame::Bomb(_)));
    if !valid {
        return Err("⏱️ Ronde Bom Angka ini sudah selesai atau kedaluwarsa.".to_string());
    }

    let outcome = {
        let Some(sess) = store.get_session_mut(channel_id) else {
            return Err("⏱️ Sesi tidak ditemukan.".to_string());
        };
        match &mut sess.game {
            ActiveGame::Bomb(r) => r.apply_guess(user_id, username, guess),
            _ => return Err("⏱️ Sesi tidak valid.".to_string()),
        }
    };

    match outcome {
        BombGuessOutcome::OutOfRange {
            min_valid,
            max_valid,
        } => Err(format!(
            "⚠️ Angka harus berada di antara **`{min_valid}`** sampai **`{max_valid}`**!"
        )),
        BombGuessOutcome::AlreadyFinished => {
            Err("⏱️ Ronde Bom Angka ini sudah meledak.".to_string())
        }
        BombGuessOutcome::Safe { .. } => {
            let snap = store
                .get_session(channel_id)
                .and_then(|s| match &s.game {
                    ActiveGame::Bomb(r) => Some(r.clone()),
                    _ => None,
                })
                .ok_or_else(|| "⏱️ Sesi Bom Angka kedaluwarsa.".to_string())?;
            Ok((snap, outcome))
        }
        BombGuessOutcome::Exploded { .. } => {
            store.record_loss(guild_id, user_id, username);
            // Crown the last player who narrowed the range (if different from the victim)
            let trapper = store.get_session(channel_id).and_then(|s| match &s.game {
                ActiveGame::Bomb(r) => r
                    .last_player
                    .clone()
                    .filter(|(uid, _)| *uid != user_id)
                    .or_else(|| r.prev_safe_player.clone().filter(|(uid, _)| *uid != user_id)),
                _ => None,
            });
            if let Some((win_uid, win_name)) = trapper {
                let (earned, _, streak) =
                    store.record_win(guild_id, win_uid, &win_name, GameKind::Bomb, BOMB_WIN_POINTS);
                if let Some(sess) = store.get_session_mut(channel_id) {
                    if let ActiveGame::Bomb(ref mut r) = sess.game {
                        r.winner = Some((win_uid, win_name, earned, streak));
                    }
                }
            }
            let snap = store
                .get_session(channel_id)
                .and_then(|s| match &s.game {
                    ActiveGame::Bomb(r) => Some(r.clone()),
                    _ => None,
                })
                .ok_or_else(|| "⏱️ Sesi Bom Angka kedaluwarsa.".to_string())?;
            Ok((snap, outcome))
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn handle_game_modal(
    http: &Client,
    state: &Arc<AppState>,
    interaction: &Value,
    id: &str,
    token: &str,
    user_id: Option<u64>,
    username: &str,
    custom_id: &str,
    field_value: &str,
) {
    let Some(gid) = interaction
        .get("guild_id")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok())
    else {
        return;
    };
    let (ch_id, _) = interaction_channel_and_msg(interaction);
    let uid = user_id.unwrap_or(0);

    if let Some(sid_str) = custom_id.strip_prefix("gm:bomb_submit:") {
        let Ok(sid) = sid_str.parse::<u64>() else {
            return;
        };
        let Ok(guess) = field_value.trim().parse::<u64>() else {
            reply_ephemeral(http, id, token, "❌ Masukkan angka bulat yang valid.").await;
            return;
        };
        let panel_msg_id = state
            .games
            .read()
            .ok()
            .and_then(|g| g.get_session(ch_id).and_then(|s| s.message_id));

        match apply_bomb_guess_and_score(state, gid, ch_id, sid, uid, username, guess) {
            Ok((round, outcome)) => {
                let msg = match outcome {
                    BombGuessOutcome::Exploded { secret } => {
                        format!("💥 **DUARRR!!** Kamu kena bom di angka **`{secret}`**!")
                    }
                    _ => format!(
                        "✅ Aman! Rentang sekarang **`{}` — `{}`**.",
                        round.min_valid(),
                        round.max_valid()
                    ),
                };
                reply_ephemeral(http, id, token, &msg).await;
                if let Some(mid) = panel_msg_id {
                    patch_game_message(http, state, ch_id, mid, build_bomb_panel(state, sid, &round)).await;
                }
            }
            Err(err) => reply_ephemeral(http, id, token, &err).await,
        }
        return;
    }

    if let Some(sid_str) = custom_id.strip_prefix("gm:scramble_submit:") {
        let Ok(sid) = sid_str.parse::<u64>() else {
            return;
        };

        enum ScrambleModalOutcome {
            Expired,
            AlreadySolved,
            Wrong,
            Won(Option<u64>, ScrambleRound),
        }

        let outcome = {
            let Ok(mut store) = state.games.write() else {
                return;
            };
            let valid = store
                .get_session(ch_id)
                .is_some_and(|s| s.id == sid && matches!(s.game, ActiveGame::Scramble(_)));
            if !valid {
                ScrambleModalOutcome::Expired
            } else {
                let mid = store.get_session(ch_id).and_then(|s| s.message_id);
                let check = store.get_session_mut(ch_id).and_then(|s| {
                    if let ActiveGame::Scramble(ref mut r) = s.game {
                        if r.solved_by.is_some() {
                            return None;
                        }
                        r.attempts += 1;
                        Some((r.check_answer(field_value), r.reward_points()))
                    } else {
                        None
                    }
                });
                match check {
                    Some((true, pts)) => {
                        let (earned, _, streak) =
                            store.record_win(gid, uid, username, GameKind::Scramble, pts);
                        let snap = store.get_session_mut(ch_id).and_then(|s| match &mut s.game {
                            ActiveGame::Scramble(r) => {
                                r.solved_by = Some((uid, username.to_string(), earned, streak));
                                Some(r.clone())
                            }
                            _ => None,
                        });
                        match snap {
                            Some(r) => ScrambleModalOutcome::Won(mid, r),
                            None => ScrambleModalOutcome::Expired,
                        }
                    }
                    Some((false, _)) => ScrambleModalOutcome::Wrong,
                    None => ScrambleModalOutcome::AlreadySolved,
                }
            }
        };

        match outcome {
            ScrambleModalOutcome::Expired => {
                reply_ephemeral(http, id, token, "⏱️ Ronde Tebak Kata ini sudah selesai.").await;
            }
            ScrambleModalOutcome::AlreadySolved => {
                reply_ephemeral(http, id, token, "⏱️ Kata ini sudah terjawab!").await;
            }
            ScrambleModalOutcome::Wrong => {
                reply_ephemeral(
                    http,
                    id,
                    token,
                    &format!(
                        "❌ `{}` belum tepat — coba lagi atau klik **💡 Hint**!",
                        field_value.trim()
                    ),
                )
                .await;
            }
            ScrambleModalOutcome::Won(panel_msg_id, round) => {
                reply_ephemeral(
                    http,
                    id,
                    token,
                    &format!("🎉 **BENAR!** Katanya adalah **`{}`**!", round.word),
                )
                .await;
                if let Some(mid) = panel_msg_id {
                    patch_game_message(
                        http,
                        state,
                        ch_id,
                        mid,
                        build_scramble_panel(state, sid, &round, false),
                    )
                    .await;
                }
            }
        }
    }
}

/// Handles live chat answers in a channel when **Bom Angka** or **Tebak Kata** is active!
/// Returns `true` if the message was consumed by an active game.
pub async fn handle_game_channel_message(
    http: &Client,
    state: &Arc<AppState>,
    msg: &Value,
    guild_id: u64,
    channel_id: u64,
    content: &str,
) -> bool {
    let trimmed = content.trim();
    if trimmed.is_empty() || trimmed.len() > 36 {
        return false;
    }

    // Ultra-fast O(1) read check: bail out immediately if this channel has no active Bomb/Scramble game!
    let active_kind = state.games.read().ok().and_then(|g| {
        let s = g.get_session(channel_id)?;
        match &s.game {
            ActiveGame::Bomb(r) if !r.is_finished() => Some((s.id, s.message_id, 1u8)),
            ActiveGame::Scramble(r) if r.solved_by.is_none() => Some((s.id, s.message_id, 2u8)),
            _ => None,
        }
    });

    let Some((sid, panel_msg_id, mode)) = active_kind else {
        return false;
    };

    let Some(uid) = msg
        .pointer("/author/id")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok())
    else {
        return false;
    };
    let username = display_name_from_msg(msg);
    let ch_str = channel_id.to_string();
    let msg_id_str = msg.get("id").and_then(Value::as_str);

    // Mode 1: Bom Angka live number guess (only intercept integers 1..=100)
    if mode == 1 {
        let Ok(num) = trimmed.parse::<u64>() else {
            return false;
        };
        if !(1..=100).contains(&num) {
            return false;
        }
        match apply_bomb_guess_and_score(state, guild_id, channel_id, sid, uid, &username, num) {
            Ok((round, outcome)) => {
                if let Some(mid) = panel_msg_id {
                    patch_game_message(http, state, channel_id, mid, build_bomb_panel(state, sid, &round)).await;
                }
                if let BombGuessOutcome::Exploded { secret } = outcome {
                    let win_line = round
                        .winner
                        .as_ref()
                        .map(|(w, _, pts, _)| format!("\n🏆 <@{w}> menang **`+{pts} poin`**!"))
                        .unwrap_or_default();
                    send_channel_reply(
                        http,
                        state,
                        &ch_str,
                        msg_id_str,
                        json!({
                            "content": format!("💥 **DUARRR!!** <@{uid}> kena BOM di angka **`{secret}`**!{win_line}")
                        }),
                    )
                    .await;
                }
                return true;
            }
            Err(err) => {
                send_channel_reply(http, state, &ch_str, msg_id_str, json!({ "content": err })).await;
                return true;
            }
        }
    }

    // Mode 2: Tebak Kata Acak live word answer (only consume when exact match so chat flows freely!)
    if mode == 2 {
        let matched = {
            let Ok(mut store) = state.games.write() else {
                return false;
            };
            let is_match = store.get_session_mut(channel_id).and_then(|s| {
                if s.id != sid {
                    return None;
                }
                if let ActiveGame::Scramble(ref mut r) = s.game {
                    if r.solved_by.is_none() && r.check_answer(trimmed) {
                        r.attempts += 1;
                        return Some(r.reward_points());
                    }
                }
                None
            });
            if let Some(pts) = is_match {
                let (earned, _, streak) =
                    store.record_win(guild_id, uid, &username, GameKind::Scramble, pts);
                store.get_session_mut(channel_id).and_then(|s| match &mut s.game {
                    ActiveGame::Scramble(r) => {
                        r.solved_by = Some((uid, username.clone(), earned, streak));
                        Some((r.clone(), earned, streak))
                    }
                    _ => None,
                })
            } else {
                None
            }
        };

        if let Some((round, earned, streak)) = matched {
            if let Some(mid) = panel_msg_id {
                patch_game_message(
                    http,
                    state,
                    channel_id,
                    mid,
                    build_scramble_panel(state, sid, &round, false),
                )
                .await;
            }
            send_channel_reply(
                http,
                state,
                &ch_str,
                msg_id_str,
                json!({
                    "content": format!(
                        "🎉 **BENAR!** <@{uid}> menebak kata **`{}`** (**`+{earned} poin`** • Streak 🔥 `{streak}`)!",
                        round.word
                    )
                }),
            )
            .await;
            return true;
        }
    }

    false
}

#[allow(clippy::too_many_arguments)]
pub async fn handle_game_mention(
    http: &Client,
    state: &Arc<AppState>,
    guild_id: u64,
    channel_id: &str,
    channel_id_u64: u64,
    message_id: Option<&str>,
    author_id: Option<u64>,
    cleaned_lower: &str,
) -> bool {
    match cleaned_lower {
        "game" | "games" | "playgame" | "party" => {
            send_channel_reply(
                http,
                state,
                channel_id,
                message_id,
                build_game_hub(state, guild_id),
            )
            .await;
            true
        }
        "leaderboard" | "lb" | "topgame" | "rank" => {
            send_channel_reply(
                http,
                state,
                channel_id,
                message_id,
                build_leaderboard_panel(state, guild_id),
            )
            .await;
            true
        }
        "trivia" | "kuis" | "quiz" => {
            let round = pick_offline_trivia(None);
            let sid = state
                .games
                .write()
                .map(|mut g| {
                    g.start_session(guild_id, channel_id_u64, None, ActiveGame::Trivia(round.clone()))
                })
                .unwrap_or(1);
            if let Some((c, mid)) = send_channel_reply(
                http,
                state,
                channel_id,
                message_id,
                build_trivia_panel(state, sid, &round, false),
            )
            .await
            {
                if let Ok(mut g) = state.games.write() {
                    g.set_session_message_id(c, sid, mid);
                }
            }
            true
        }
        "bom" | "bomb" | "bomangka" => {
            let round = BombRound::new();
            let sid = state
                .games
                .write()
                .map(|mut g| {
                    g.start_session(guild_id, channel_id_u64, None, ActiveGame::Bomb(round.clone()))
                })
                .unwrap_or(1);
            if let Some((c, mid)) = send_channel_reply(
                http,
                state,
                channel_id,
                message_id,
                build_bomb_panel(state, sid, &round),
            )
            .await
            {
                if let Ok(mut g) = state.games.write() {
                    g.set_session_message_id(c, sid, mid);
                }
            }
            true
        }
        "tebakkata" | "scramble" | "kata" => {
            let round = pick_scramble_round();
            let sid = state
                .games
                .write()
                .map(|mut g| {
                    g.start_session(
                        guild_id,
                        channel_id_u64,
                        None,
                        ActiveGame::Scramble(round.clone()),
                    )
                })
                .unwrap_or(1);
            if let Some((c, mid)) = send_channel_reply(
                http,
                state,
                channel_id,
                message_id,
                build_scramble_panel(state, sid, &round, false),
            )
            .await
            {
                if let Ok(mut g) = state.games.write() {
                    g.set_session_message_id(c, sid, mid);
                }
            }
            true
        }
        "tebaklagu" | "musicquiz" => {
            ensure_voice_for_play(state, Some(guild_id), author_id);
            tokio::time::sleep(Duration::from_millis(250)).await;
            match start_music_quiz_round(http, state).await {
                Ok(round) => {
                    let sid = state
                        .games
                        .write()
                        .map(|mut g| {
                            g.start_session(
                                guild_id,
                                channel_id_u64,
                                None,
                                ActiveGame::MusicQuiz(round.clone()),
                            )
                        })
                        .unwrap_or(1);
                    if let Some((c, mid)) = send_channel_reply(
                        http,
                        state,
                        channel_id,
                        message_id,
                        build_music_quiz_panel(state, sid, &round, false),
                    )
                    .await
                    {
                        if let Ok(mut g) = state.games.write() {
                            g.set_session_message_id(c, sid, mid);
                        }
                    }
                }
                Err(err) => {
                    send_channel_reply(
                        http,
                        state,
                        channel_id,
                        message_id,
                        json!({ "content": format!("❌ {err}") }),
                    )
                    .await;
                }
            }
            true
        }
        _ => false,
    }
}
