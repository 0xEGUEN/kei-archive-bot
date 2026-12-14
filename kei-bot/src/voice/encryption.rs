use aes_gcm::{aead::AeadInPlace, Aes256Gcm, KeyInit};
use chacha20poly1305::XChaCha20Poly1305;

pub const PREFERRED_MODES: [&str; 2] = [
    "aead_aes256_gcm_rtpsize",
    "aead_xchacha20_poly1305_rtpsize",
];

pub const SILENT_FRAME: [u8; 3] = [0xF8, 0xFF, 0xFE];

pub enum TransportCipher {
    Aes256Gcm(Box<Aes256Gcm>),
    XChaCha20Poly1305(Box<XChaCha20Poly1305>),
}

impl TransportCipher {
    pub fn from_mode(mode: &str, key: &[u8]) -> Result<Self, String> {
        match mode {
            "aead_aes256_gcm_rtpsize" => Aes256Gcm::new_from_slice(key)
                .map(|c| Self::Aes256Gcm(Box::new(c)))
                .map_err(|_| "Invalid AES-256-GCM secret key length".to_string()),
            "aead_xchacha20_poly1305_rtpsize" => XChaCha20Poly1305::new_from_slice(key)
                .map(|c| Self::XChaCha20Poly1305(Box::new(c)))
                .map_err(|_| "Invalid XChaCha20-Poly1305 secret key length".to_string()),
            other => Err(format!("Unsupported transport encryption mode: {other}")),
        }
    }

    pub fn encrypt_rtp_packet(
        &self,
        ssrc: u32,
        seq: u16,
        timestamp: u32,
        nonce_val: u32,
        payload: &[u8],
    ) -> Result<Vec<u8>, String> {
        let mut header = [0u8; 12];
        header[0] = 0x80; // RTP v2
        header[1] = 0x78; // Payload type 120 (Opus)
        header[2..4].copy_from_slice(&seq.to_be_bytes());
        header[4..8].copy_from_slice(&timestamp.to_be_bytes());
        header[8..12].copy_from_slice(&ssrc.to_be_bytes());

        let nonce_be = nonce_val.to_be_bytes();
        let mut body = payload.to_vec();

        let tag_bytes: [u8; 16] = match self {
            Self::Aes256Gcm(cipher) => {
                let mut nonce = aes_gcm::Nonce::default();
                nonce[..4].copy_from_slice(&nonce_be);
                let tag = cipher
                    .encrypt_in_place_detached(&nonce, &header, &mut body)
                    .map_err(|_| "AES-GCM encrypt failed".to_string())?;
                tag.into()
            }
            Self::XChaCha20Poly1305(cipher) => {
                let mut nonce = chacha20poly1305::XNonce::default();
                nonce[..4].copy_from_slice(&nonce_be);
                let tag = cipher
                    .encrypt_in_place_detached(&nonce, &header, &mut body)
                    .map_err(|_| "XChaCha20 encrypt failed".to_string())?;
                tag.into()
            }
        };

        let mut pkt = Vec::with_capacity(12 + body.len() + 16 + 4);
        pkt.extend_from_slice(&header);
        pkt.extend_from_slice(&body);
        pkt.extend_from_slice(&tag_bytes);
        pkt.extend_from_slice(&nonce_be);
        Ok(pkt)
    }
}
