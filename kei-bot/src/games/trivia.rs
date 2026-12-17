use std::{collections::HashSet, sync::Arc, time::Duration};

use reqwest::Client;
use serde_json::{json, Value};
use tokio::time::timeout;

use crate::{
    ai::send_chat_completion_req,
    games::{rand_u64, shuffle_slice},
    state::AppState,
};

pub const TRIVIA_BASE_POINTS: u64 = 25;

#[derive(Clone, Debug)]
pub struct TriviaRound {
    pub category: String,
    pub question: String,
    pub options: [String; 4],
    pub correct_idx: usize,
    pub explanation: String,
    pub from_ai: bool,
    pub attempted_users: HashSet<u64>,
    pub wrong_guesses: usize,
    pub solved_by: Option<(u64, String, u64, u64)>, // (uid, name, earned, streak)
}

struct OfflineQuestion {
    category: &'static str,
    question: &'static str,
    correct: &'static str,
    wrong: [&'static str; 3],
    explanation: &'static str,
}

const OFFLINE_BANK: &[OfflineQuestion] = &[
    // --- ANIME ---
    OfflineQuestion {
        category: "Anime",
        question: "Di anime Blue Archive, apa nama kota akademi tempat Sensei bertugas?",
        correct: "Kivotos",
        wrong: ["Inazuma", "Aincrad", "Teyvat"],
        explanation: "Seluruh akademi di Blue Archive berada di kota megapolitan Kivotos.",
    },
    OfflineQuestion {
        category: "Anime",
        question: "Siapa nama asli karakter 'L' dalam seri anime Death Note?",
        correct: "L Lawliet",
        wrong: ["Light Yagami", "Nate River", "Mihael Keehl"],
        explanation: "Nama lengkap detektif jenius L di Death Note adalah L Lawliet.",
    },
    OfflineQuestion {
        category: "Anime",
        question: "Apa nama teknik pamungkas Domain Expansion milik Satoru Gojo di Jujutsu Kaisen?",
        correct: "Unlimited Void",
        wrong: ["Malevolent Shrine", "Chimera Shadow Garden", "Coffin of the Iron Mountain"],
        explanation: "Domain Expansion Gojo adalah Muryokusho (Unlimited Void).",
    },
    OfflineQuestion {
        category: "Anime",
        question: "Di anime Frieren: Beyond Journey's End, berapa lama petualangan Frieren bersama party Himmel?",
        correct: "10 tahun",
        wrong: ["3 tahun", "25 tahun", "100 tahun"],
        explanation: "Perjalanan mengalahkan Raja Iblis berlangsung selama 10 tahun.",
    },
    OfflineQuestion {
        category: "Anime",
        question: "Buah iblis apa yang dimakan Monkey D. Luffy di One Piece?",
        correct: "Gomu Gomu no Mi (Hito Hito no Mi, Model: Nika)",
        wrong: ["Mera Mera no Mi", "Ope Ope no Mi", "Gura Gura no Mi"],
        explanation: "Awalnya dikenal sebagai Gomu Gomu no Mi, nama aslinya adalah Hito Hito no Mi, Model: Nika.",
    },
    OfflineQuestion {
        category: "Anime",
        question: "Studio animasi mana yang memproduksi anime Demon Slayer (Kimetsu no Yaiba)?",
        correct: "ufotable",
        wrong: ["MAPPA", "Wit Studio", "Kyoto Animation"],
        explanation: "ufotable terkenal dengan animasi efek pernapasan di Demon Slayer.",
    },
    OfflineQuestion {
        category: "Anime",
        question: "Di Attack on Titan, siapa pemilik awal kekuatan Colossal Titan yang menghancurkan Wall Maria?",
        correct: "Bertholdt Hoover",
        wrong: ["Reiner Braun", "Zeke Yeager", "Armin Arlert"],
        explanation: "Bertholdt Hoover adalah Colossal Titan yang menjebol gerbang Shiganshina.",
    },
    OfflineQuestion {
        category: "Anime",
        question: "Siapa vokalis duo Jepang YOASOBI yang menyanyikan opening Oshi no Ko ('Idol')?",
        correct: "ikura (Lilas Ikuta)",
        wrong: ["Ado", "LiSA", "Aimer"],
        explanation: "YOASOBI terdiri dari komposer Ayase dan vokalis ikura (Lilas Ikuta).",
    },
    OfflineQuestion {
        category: "Anime",
        question: "Di Bocchi the Rock!, apa nama band tempat Hitori Gotoh bermain gitar?",
        correct: "Kessoku Band",
        wrong: ["Ho-kago Tea Time", "Afterglow", "SICK HACK"],
        explanation: "Kessoku Band (Band Ikatan Kabel) beranggotakan Bocchi, Nijika, Ryo, dan Kita.",
    },
    OfflineQuestion {
        category: "Anime",
        question: "Di Chainsaw Man, apa nama iblis anjing kecil berwarna oranye yang bersatu dengan Denji?",
        correct: "Pochita",
        wrong: ["Kon", "Power", "Nyako"],
        explanation: "Pochita adalah Chainsaw Devil yang menjadi jantung Denji.",
    },
    // --- GAMING ---
    OfflineQuestion {
        category: "Gaming",
        question: "Di game Minecraft, berapa banyak blok Obsidian minimal yang dibutuhkan untuk membuat bingkai Nether Portal?",
        correct: "10 blok",
        wrong: ["8 blok", "14 blok", "16 blok"],
        explanation: "Bingkai 4×5 tanpa sudut hanya memerlukan 10 blok Obsidian.",
    },
    OfflineQuestion {
        category: "Gaming",
        question: "Di Valorant, agent mana yang memiliki ultimate bernama 'Blade Storm'?",
        correct: "Jett",
        wrong: ["Reyna", "Yoru", "Neon"],
        explanation: "Blade Storm milik Jett memanggil 5 pisau kunai yang reset setiap kill.",
    },
    OfflineQuestion {
        category: "Gaming",
        question: "Siapa pengembang (developer) dari game Elden Ring dan seri Dark Souls?",
        correct: "FromSoftware",
        wrong: ["Capcom", "CD Projekt Red", "Square Enix"],
        explanation: "FromSoftware dipimpin oleh Hidetaka Miyazaki mengembangkan seri Soulsborne & Elden Ring.",
    },
    OfflineQuestion {
        category: "Gaming",
        question: "Di Genshin Impact, elemen (Vision) apa yang dimiliki oleh Raiden Shogun?",
        correct: "Electro",
        wrong: ["Pyro", "Hydro", "Anemo"],
        explanation: "Raiden Shogun adalah Electro Archon penguasa Inazuma.",
    },
    OfflineQuestion {
        category: "Gaming",
        question: "Di Mobile Legends: Bang Bang, monster jungle besar yang muncul untuk membantu mendorong lane disebut?",
        correct: "Lord",
        wrong: ["Baron Nashor", "Roshan", "Turtle"],
        explanation: "Mengalahkan Lord akan memanggilnya untuk membantu push turret musuh.",
    },
    OfflineQuestion {
        category: "Gaming",
        question: "Apa nama kota fiksi utama yang menjadi latar game Grand Theft Auto V (GTA V)?",
        correct: "Los Santos",
        wrong: ["Liberty City", "Vice City", "San Fierro"],
        explanation: "GTA V berlatar di Los Santos dan Blaine County yang terinspirasi dari Los Angeles.",
    },
    OfflineQuestion {
        category: "Gaming",
        question: "Di Counter-Strike (CS2), berapa detik waktu default sampai bom C4 meledak setelah ditanam?",
        correct: "40 detik",
        wrong: ["30 detik", "45 detik", "60 detik"],
        explanation: "Timer C4 kompetitif di CS:GO dan CS2 adalah 40 detik.",
    },
    OfflineQuestion {
        category: "Gaming",
        question: "Di Honkai: Star Rail, apa nama kereta luar angkasa yang dinaiki Trailblazer?",
        correct: "Astral Express",
        wrong: ["Starlight Voyager", "Hyperion", "Solaris Rail"],
        explanation: "Astral Express adalah kereta peninggalan Aeon Akivili.",
    },
    OfflineQuestion {
        category: "Gaming",
        question: "Game sandbox populer 'Terraria' pertama kali dirilis pada tahun berapa?",
        correct: "2011",
        wrong: ["2009", "2014", "2016"],
        explanation: "Terraria dirilis oleh Re-Logic pada Mei 2011.",
    },
    OfflineQuestion {
        category: "Gaming",
        question: "Di Roblox, apa nama mata uang virtual resmi yang dipakai pemain?",
        correct: "Robux",
        wrong: ["V-Bucks", "Minecoins", "Primogems"],
        explanation: "Robux adalah mata uang resmi Roblox (menggantikan Tix di 2016).",
    },
    // --- UMUM ---
    OfflineQuestion {
        category: "Umum",
        question: "Apa nama samudra terluas dan terdalam di planet Bumi?",
        correct: "Samudra Pasifik",
        wrong: ["Samudra Atlantik", "Samudra Hindia", "Samudra Arktik"],
        explanation: "Samudra Pasifik mencakup hampir sepertiga permukaan Bumi dan memiliki Palung Mariana.",
    },
    OfflineQuestion {
        category: "Umum",
        question: "Negara manakah yang dijuluki 'Negeri Matahari Terbit'?",
        correct: "Jepang",
        wrong: ["Korea Selatan", "Thailand", "Tiongkok"],
        explanation: "Dalam bahasa Jepang, Nihon/Nippon secara harfiah berarti 'asal matahari'.",
    },
    OfflineQuestion {
        category: "Umum",
        question: "Gunung tertinggi di Indonesia adalah...",
        correct: "Puncak Jaya (Carstensz Pyramid)",
        wrong: ["Gunung Kerinci", "Gunung Semeru", "Gunung Rinjani"],
        explanation: "Puncak Jaya di Papua memiliki ketinggian sekitar 4.884 meter di atas permukaan laut.",
    },
    OfflineQuestion {
        category: "Umum",
        question: "Berapa jumlah provinsi di Indonesia saat ini (setelah pemekaran Papua)?",
        correct: "38 provinsi",
        wrong: ["34 provinsi", "36 provinsi", "40 provinsi"],
        explanation: "Sejak akhir 2022, Indonesia memiliki total 38 provinsi.",
    },
    OfflineQuestion {
        category: "Umum",
        question: "Ibu kota negara Australia adalah...",
        correct: "Canberra",
        wrong: ["Sydney", "Melbourne", "Perth"],
        explanation: "Meski Sydney dan Melbourne lebih besar, ibu kota resmi Australia adalah Canberra.",
    },
    OfflineQuestion {
        category: "Umum",
        question: "Candi Borobudur terletak di provinsi mana di Indonesia?",
        correct: "Jawa Tengah",
        wrong: ["DI Yogyakarta", "Jawa Timur", "Jawa Barat"],
        explanation: "Candi Borobudur berada di Kabupaten Magelang, Provinsi Jawa Tengah.",
    },
    OfflineQuestion {
        category: "Umum",
        question: "Berapa banyak warna utama pada pelangi klasik (MEJIKUHIBINIU)?",
        correct: "7 warna",
        wrong: ["5 warna", "6 warna", "8 warna"],
        explanation: "Merah, Jingga, Kuning, Hijau, Biru, Nila, Ungu — total 7 warna.",
    },
    OfflineQuestion {
        category: "Umum",
        question: "Alat musik tradisional 'Angklung' berasal dari daerah mana?",
        correct: "Jawa Barat",
        wrong: ["Bali", "Sumatera Barat", "Sulawesi Selatan"],
        explanation: "Angklung terbuat dari bambu dan berasal dari masyarakat Sunda di Jawa Barat.",
    },
    OfflineQuestion {
        category: "Umum",
        question: "Siapa pelukis terkenal di balik mahakarya 'Mona Lisa'?",
        correct: "Leonardo da Vinci",
        wrong: ["Vincent van Gogh", "Pablo Picasso", "Michelangelo"],
        explanation: "Leonardo da Vinci melukis Mona Lisa pada awal abad ke-16.",
    },
    OfflineQuestion {
        category: "Umum",
        question: "Benua terkecil di dunia berdasarkan luas daratannya adalah...",
        correct: "Australia",
        wrong: ["Eropa", "Antartika", "Amerika Selatan"],
        explanation: "Australia (Oseania) adalah benua terkecil sekaligus pulau terbesar di dunia.",
    },
    // --- SAINS & TEKNOLOGI ---
    OfflineQuestion {
        category: "Sains & Tech",
        question: "Planet mana di Tata Surya yang dikenal sebagai 'Planet Merah'?",
        correct: "Mars",
        wrong: ["Venus", "Jupiter", "Merkurius"],
        explanation: "Warna merah Mars berasal dari kandungan oksida besi (karat) di permukaannya.",
    },
    OfflineQuestion {
        category: "Sains & Tech",
        question: "Apa simbol kimia dari unsur Emas pada tabel periodik?",
        correct: "Au",
        wrong: ["Ag", "Gd", "Fe"],
        explanation: "Au berasal dari kata Latin 'Aurum' (sedangkan Ag adalah Perak/Argentum).",
    },
    OfflineQuestion {
        category: "Sains & Tech",
        question: "Bahasa pemrograman apa yang menjadi fondasi bot ini (terkenal dengan maskot kepiting Ferris)?",
        correct: "Rust",
        wrong: ["Go", "Python", "Zig"],
        explanation: "Rust terkenal cepat, hemat memori, memory-safe, dan bermaskot Ferris si kepiting.",
    },
    OfflineQuestion {
        category: "Sains & Tech",
        question: "Berapa derajat sudut total dalam sebuah segitiga pada bidang datar?",
        correct: "180°",
        wrong: ["90°", "270°", "360°"],
        explanation: "Jumlah ketiga sudut dalam segitiga Euklides selalu tepat 180 derajat.",
    },
    OfflineQuestion {
        category: "Sains & Tech",
        question: "Dalam jaringan komputer, singkatan 'HTTP' berarti...",
        correct: "HyperText Transfer Protocol",
        wrong: ["High Transmission Text Path", "Hyper Terminal Transport Port", "Host Transfer Tool Protocol"],
        explanation: "HTTP (HyperText Transfer Protocol) adalah protokol dasar pertukaran data di web.",
    },
    OfflineQuestion {
        category: "Sains & Tech",
        question: "Gas apa yang paling banyak menyusun atmosfer Bumi (sekitar 78%)?",
        correct: "Nitrogen",
        wrong: ["Oksigen", "Karbon Dioksida", "Hidrogen"],
        explanation: "Atmosfer Bumi terdiri dari ~78% Nitrogen, ~21% Oksigen, dan ~1% gas lainnya.",
    },
    OfflineQuestion {
        category: "Sains & Tech",
        question: "Kecepatan cahaya di ruang hampa mendekati angka berapa?",
        correct: "300.000 km/detik",
        wrong: ["30.000 km/detik", "150.000 km/detik", "1.000.000 km/detik"],
        explanation: "Kecepatan cahaya persisnya 299.792.458 meter per detik (~300.000 km/dtk).",
    },
    OfflineQuestion {
        category: "Sains & Tech",
        question: "Organ tubuh manusia yang berfungsi memompa darah ke seluruh tubuh adalah...",
        correct: "Jantung",
        wrong: ["Paru-paru", "Hati", "Ginjal"],
        explanation: "Jantung berdetak sekitar 60–100 kali per menit memompa darah kaya oksigen.",
    },
    OfflineQuestion {
        category: "Sains & Tech",
        question: "1 Kilobyte (KB) dalam standar biner komputer klasik setara dengan berapa Byte?",
        correct: "1.024 Byte",
        wrong: ["512 Byte", "2.048 Byte", "256 Byte"],
        explanation: "Dalam basis biner (2^10), 1 KiB = 1.024 Byte.",
    },
    OfflineQuestion {
        category: "Sains & Tech",
        question: "Hewan mamalia tercepat di darat adalah...",
        correct: "Cheetah",
        wrong: ["Singa", "Kuda", "Serigala"],
        explanation: "Cheetah dapat berlari hingga ~110–120 km/jam dalam sprint singkat.",
    },
];

pub fn pick_offline_trivia(category_filter: Option<&str>) -> TriviaRound {
    let filter_low = category_filter
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty() && s != "random" && s != "acak" && s != "ai");

    let filtered: Vec<&OfflineQuestion> = match filter_low.as_deref() {
        Some(f) => {
            let matches: Vec<&OfflineQuestion> = OFFLINE_BANK
                .iter()
                .filter(|q| q.category.to_ascii_lowercase().contains(f))
                .collect();
            if matches.is_empty() {
                OFFLINE_BANK.iter().collect()
            } else {
                matches
            }
        }
        None => OFFLINE_BANK.iter().collect(),
    };

    let idx = (rand_u64() as usize) % filtered.len();
    let q = filtered[idx];

    let mut tagged = vec![
        (q.correct.to_string(), true),
        (q.wrong[0].to_string(), false),
        (q.wrong[1].to_string(), false),
        (q.wrong[2].to_string(), false),
    ];
    shuffle_slice(&mut tagged);

    let correct_idx = tagged.iter().position(|(_, ok)| *ok).unwrap_or(0);
    let options = [
        tagged[0].0.clone(),
        tagged[1].0.clone(),
        tagged[2].0.clone(),
        tagged[3].0.clone(),
    ];

    TriviaRound {
        category: q.category.to_string(),
        question: q.question.to_string(),
        options,
        correct_idx,
        explanation: q.explanation.to_string(),
        from_ai: false,
        attempted_users: HashSet::new(),
        wrong_guesses: 0,
        solved_by: None,
    }
}

pub fn parse_ai_trivia_json(raw: &str) -> Option<TriviaRound> {
    let start = raw.find('{')?;
    let end = raw.rfind('}')?;
    if end <= start {
        return None;
    }
    let val: Value = serde_json::from_str(&raw[start..=end]).ok()?;
    let question = val.get("question").and_then(Value::as_str)?.trim().to_string();
    if question.len() < 10 {
        return None;
    }
    let opts_arr = val.get("options").and_then(Value::as_array)?;
    if opts_arr.len() != 4 {
        return None;
    }
    let raw_opts: Vec<String> = opts_arr
        .iter()
        .filter_map(|v| v.as_str().map(|s| s.trim().chars().take(76).collect::<String>()))
        .filter(|s| !s.is_empty())
        .collect();
    if raw_opts.len() != 4 {
        return None;
    }
    let ans_idx = val.get("answer_index").and_then(Value::as_u64)? as usize;
    if ans_idx >= 4 {
        return None;
    }
    let category = val
        .get("category")
        .and_then(Value::as_str)
        .unwrap_or("AI Trivia")
        .trim()
        .chars()
        .take(32)
        .collect::<String>();
    let explanation = val
        .get("explanation")
        .and_then(Value::as_str)
        .unwrap_or("Jawaban benar!")
        .trim()
        .chars()
        .take(220)
        .collect::<String>();

    let mut tagged: Vec<(String, bool)> = raw_opts
        .into_iter()
        .enumerate()
        .map(|(i, s)| (s, i == ans_idx))
        .collect();
    shuffle_slice(&mut tagged);
    let correct_idx = tagged.iter().position(|(_, ok)| *ok).unwrap_or(0);

    Some(TriviaRound {
        category: if category.is_empty() {
            "AI Trivia".to_string()
        } else {
            category
        },
        question: question.chars().take(260).collect(),
        options: [
            tagged[0].0.clone(),
            tagged[1].0.clone(),
            tagged[2].0.clone(),
            tagged[3].0.clone(),
        ],
        correct_idx,
        explanation,
        from_ai: true,
        attempted_users: HashSet::new(),
        wrong_guesses: 0,
        solved_by: None,
    })
}

pub async fn generate_ai_trivia(
    http: &Client,
    state: &Arc<AppState>,
    topic_hint: Option<&str>,
) -> Option<TriviaRound> {
    let api_key = state.config.ai.api_key.clone()?;
    let topic = topic_hint
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("random") && !s.eq_ignore_ascii_case("ai"))
        .unwrap_or("campuran seru (Anime, Gaming, Sains, Pop Culture, atau Pengetahuan Umum)");

    let seed = rand_u64() % 10_000;
    let body = json!({
        "model": state.ai_model(),
        "messages": [
            {
                "role": "system",
                "content": "Kamu adalah pembuat soal kuis trivia Discord berbahasa Indonesia yang kreatif, akurat secara fakta, dan seru untuk main bareng. Balas HANYA JSON valid tanpa markdown: {\"category\": \"Nama Kategori\", \"question\": \"Pertanyaan singkat jelas\", \"options\": [\"Pilihan 1\", \"Pilihan 2\", \"Pilihan 3\", \"Pilihan 4\"], \"answer_index\": 0, \"explanation\": \"Penjelasan singkat 1 kalimat\"}. Pastikan setiap pilihan maksimal 60 karakter dan hanya 1 jawaban benar."
            },
            {
                "role": "user",
                "content": format!("Buat 1 soal trivia baru dan unik (seed #{seed}) bertopik: {topic}.")
            }
        ],
        "max_tokens": 260,
        "temperature": 0.9
    });

    let resp = send_chat_completion_req(http, state, &api_key, &body).await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let val = timeout(Duration::from_secs(10), resp.json::<Value>())
        .await
        .ok()?
        .ok()?;

    let p_tok = val.pointer("/usage/prompt_tokens").and_then(Value::as_u64).unwrap_or(0);
    let c_tok = val.pointer("/usage/completion_tokens").and_then(Value::as_u64).unwrap_or(0);
    let t_tok = val
        .pointer("/usage/total_tokens")
        .and_then(Value::as_u64)
        .unwrap_or_else(|| p_tok.saturating_add(c_tok));
    if t_tok > 0 {
        state.record_ai_usage(p_tok, c_tok, t_tok, false, &state.ai_model(), None, None, None, None, None);
    }

    let raw = val
        .pointer("/choices/0/message/content")
        .and_then(Value::as_str)?;
    parse_ai_trivia_json(raw)
}

#[cfg(test)]
mod tests {
    use super::{parse_ai_trivia_json, pick_offline_trivia};

    #[test]
    fn picks_valid_offline_trivia_by_category() {
        let q = pick_offline_trivia(Some("anime"));
        assert_eq!(q.category, "Anime");
        assert!(q.correct_idx < 4);
        assert!(!q.question.is_empty());
    }

    #[test]
    fn parses_ai_trivia_json_safely() {
        let raw = "```json\n{\"category\":\"Gaming\",\"question\":\"Apa warna koin emas di Mario?\",\"options\":[\"Kuning\",\"Ungu\",\"Hitam\",\"Coklat\"],\"answer_index\":0,\"explanation\":\"Koin Mario berwarna kuning emas.\"}\n```";
        let parsed = parse_ai_trivia_json(raw).expect("valid trivia json");
        assert!(parsed.from_ai);
        assert_eq!(parsed.options[parsed.correct_idx], "Kuning");
    }
}
