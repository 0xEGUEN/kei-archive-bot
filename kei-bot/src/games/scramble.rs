use crate::games::{rand_u64, shuffle_slice};

pub const SCRAMBLE_BASE_POINTS: u64 = 30;

#[derive(Clone, Debug)]
pub struct ScrambleRound {
    pub category: String,
    pub word: String,
    pub scrambled: String,
    pub clue: String,
    pub hints_used: usize,
    pub attempts: usize,
    pub solved_by: Option<(u64, String, u64, u64)>, // (uid, name, earned, streak)
}

struct WordEntry {
    category: &'static str,
    word: &'static str,
    clue: &'static str,
}

const WORD_BANK: &[WordEntry] = &[
    // --- INDONESIA ---
    WordEntry { category: "Indonesia", word: "ANGKLUNG", clue: "Alat musik bambu tradisional dari Jawa Barat" },
    WordEntry { category: "Indonesia", word: "RENDANG", clue: "Masakan daging khas Minangkabau yang mendunia" },
    WordEntry { category: "Indonesia", word: "KOMODO", clue: "Kadal purba raksasa endemik Nusa Tenggara Timur" },
    WordEntry { category: "Indonesia", word: "BOROBUDUR", clue: "Candi Buddha terbesar di dunia di Jawa Tengah" },
    WordEntry { category: "Indonesia", word: "GARUDA", clue: "Burung lambang negara Indonesia" },
    WordEntry { category: "Indonesia", word: "WAYANG", clue: "Seni pertunjukan bayangan khas Jawa & Bali" },
    WordEntry { category: "Indonesia", word: "BATIK", clue: "Kain bermotif warisan budaya UNESCO dari Indonesia" },
    WordEntry { category: "Indonesia", word: "NUSANTARA", clue: "Sebutan kepulauan Indonesia / nama IKN" },
    WordEntry { category: "Indonesia", word: "MERAPI", clue: "Gunung berapi aktif terkenal di perbatasan Jateng–DIY" },
    WordEntry { category: "Indonesia", word: "PEMPEK", clue: "Kuliner khas Palembang dengan kuah cuko" },
    WordEntry { category: "Indonesia", word: "GAMELAN", clue: "Ansambel musik tradisional Jawa & Bali" },
    WordEntry { category: "Indonesia", word: "RAFFLESIA", clue: "Bunga raksasa langka dari hutan Sumatera" },
    // --- ANIME ---
    WordEntry { category: "Anime", word: "KIVOTOS", clue: "Kota akademi utama di Blue Archive" },
    WordEntry { category: "Anime", word: "FRIEREN", clue: "Penyihir elf dari anime Beyond Journey's End" },
    WordEntry { category: "Anime", word: "POCHITA", clue: "Iblis gergaji kecil berwarna oranye di Chainsaw Man" },
    WordEntry { category: "Anime", word: "SHARINGAN", clue: "Mata merah khas klan Uchiha di Naruto" },
    WordEntry { category: "Anime", word: "BANKAI", clue: "Pelepasan kekuatan tingkat akhir Zanpakuto di Bleach" },
    WordEntry { category: "Anime", word: "TITAN", clue: "Makhluk raksasa di Attack on Titan" },
    WordEntry { category: "Anime", word: "AKATSUKI", clue: "Organisasi ninja berjubah awan merah di Naruto" },
    WordEntry { category: "Anime", word: "TANJIRO", clue: "Protagonis Demon Slayer pemakai Pernapasan Air/Matahari" },
    WordEntry { category: "Anime", word: "GOJO", clue: "Penyihir Jujutsu terkuat pemakai Limitless" },
    WordEntry { category: "Anime", word: "BOCCHI", clue: "Gitaris pemalu berambut pink dari Kessoku Band" },
    WordEntry { category: "Anime", word: "YORUSHIKA", clue: "Duo musik Jepang populer (Suis & n-buna)" },
    WordEntry { category: "Anime", word: "NAKAMA", clue: "Kata Jepang terkenal di One Piece yang berarti rekan/sahabat" },
    // --- GAMING ---
    WordEntry { category: "Gaming", word: "VALORANT", clue: "Game FPS taktis 5v5 dari Riot Games" },
    WordEntry { category: "Gaming", word: "MINECRAFT", clue: "Game sandbox blok legendaris buatan Mojang" },
    WordEntry { category: "Gaming", word: "OBSIDIAN", clue: "Blok hitam keras pembuat Nether Portal" },
    WordEntry { category: "Gaming", word: "RESPAWN", clue: "Muncul kembali di peta setelah gugur dalam game" },
    WordEntry { category: "Gaming", word: "CLUTCH", clue: "Memenangkan ronde kritis saat tersisa sendirian melawan musuh" },
    WordEntry { category: "Gaming", word: "TERRARIA", clue: "Game petualangan sandbox 2D penuh boss" },
    WordEntry { category: "Gaming", word: "GENSHIN", clue: "Game RPG open-world gacha di dunia Teyvat" },
    WordEntry { category: "Gaming", word: "ROBLOX", clue: "Platform jutaan mini-game dengan mata uang Robux" },
    WordEntry { category: "Gaming", word: "CHECKPOINT", clue: "Titik simpan otomatis saat melewati bagian level" },
    WordEntry { category: "Gaming", word: "SPEEDRUN", clue: "Tantangan menamatkan game secepat mungkin" },
    WordEntry { category: "Gaming", word: "HEADSHOT", clue: "Tembakan tepat ke kepala musuh dengan damage maksimal" },
    WordEntry { category: "Gaming", word: "OVERCLOCK", clue: "Menaikkan kecepatan clock CPU/GPU di atas standar" },
    // --- TEKNOLOGI & UMUM ---
    WordEntry { category: "Teknologi", word: "DISCORD", clue: "Aplikasi chat & voice favorit para gamer" },
    WordEntry { category: "Teknologi", word: "FIREWALL", clue: "Sistem pertahanan jaringan dari akses ilegal" },
    WordEntry { category: "Teknologi", word: "ALGORITMA", clue: "Langkah logis terstruktur untuk menyelesaikan masalah" },
    WordEntry { category: "Teknologi", word: "DATABASE", clue: "Tempat penyimpanan data terstruktur di server" },
    WordEntry { category: "Teknologi", word: "ENKRIPSI", clue: "Proses mengacak data agar aman dari penyadap" },
    WordEntry { category: "Teknologi", word: "COMPILER", clue: "Penerjemah kode sumber menjadi program biner" },
    WordEntry { category: "Teknologi", word: "KEYBOARD", clue: "Papan ketik tombol mekanikal/membran untuk komputer" },
    WordEntry { category: "Teknologi", word: "SATELLITE", clue: "Wahana pengorbit planet untuk komunikasi & GPS" },
    WordEntry { category: "Teknologi", word: "GALAKSI", clue: "Kumpulan miliaran bintang seperti Bima Sakti" },
    WordEntry { category: "Teknologi", word: "GRAVITASI", clue: "Gaya tarik menarik antar benda bermassa di alam semesta" },
    WordEntry { category: "Teknologi", word: "PHISHING", clue: "Serangan penipuan untuk mencuri akun atau data" },
    WordEntry { category: "Teknologi", word: "LAVALINK", clue: "Server audio berkinerja tinggi untuk bot musik Discord" },
];

pub fn scramble_word(word: &str) -> String {
    let mut chars: Vec<char> = word.chars().collect();
    if chars.len() <= 1 {
        return word.to_string();
    }
    for _ in 0..16 {
        shuffle_slice(&mut chars);
        let candidate: String = chars.iter().collect();
        if candidate != word {
            return candidate;
        }
    }
    chars.rotate_left(1);
    chars.iter().collect()
}

pub fn pick_scramble_round() -> ScrambleRound {
    let idx = (rand_u64() as usize) % WORD_BANK.len();
    let e = &WORD_BANK[idx];
    ScrambleRound {
        category: e.category.to_string(),
        word: e.word.to_string(),
        scrambled: scramble_word(e.word),
        clue: e.clue.to_string(),
        hints_used: 0,
        attempts: 0,
        solved_by: None,
    }
}

impl ScrambleRound {
    pub fn spaced_scrambled(&self) -> String {
        self.scrambled
            .chars()
            .map(|c| c.to_string())
            .collect::<Vec<_>>()
            .join(" ")
    }

    pub fn max_hints(&self) -> usize {
        (self.word.chars().count() / 2).max(1)
    }

    pub fn can_hint(&self) -> bool {
        self.solved_by.is_none() && self.hints_used < self.max_hints()
    }

    pub fn masked_hint(&self) -> String {
        let reveal_count = self.hints_used.min(self.word.chars().count());
        self.word
            .chars()
            .enumerate()
            .map(|(i, c)| {
                if i < reveal_count {
                    c.to_string()
                } else {
                    "_".to_string()
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    pub fn reward_points(&self) -> u64 {
        SCRAMBLE_BASE_POINTS
            .saturating_sub((self.hints_used as u64).saturating_mul(5))
            .max(10)
    }

    pub fn check_answer(&self, raw: &str) -> bool {
        let normalized: String = raw
            .trim()
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .map(|c| c.to_ascii_uppercase())
            .collect();
        normalized == self.word
    }
}

#[cfg(test)]
mod tests {
    use super::{pick_scramble_round, scramble_word};

    #[test]
    fn scramble_always_changes_word_and_preserves_letters() {
        let orig = "LAVALINK";
        let sc = scramble_word(orig);
        assert_ne!(sc, orig);
        let mut a: Vec<char> = orig.chars().collect();
        let mut b: Vec<char> = sc.chars().collect();
        a.sort();
        b.sort();
        assert_eq!(a, b);
    }

    #[test]
    fn round_checks_answers_case_insensitively() {
        let r = pick_scramble_round();
        assert!(r.check_answer(&r.word.to_lowercase()));
        assert!(!r.check_answer("zzzzzz"));
    }
}
