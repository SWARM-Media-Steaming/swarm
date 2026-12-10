//! Authenticated encryption for the few secrets the service must be able to
//! read back (sign-in provider client secrets). AES-256-GCM with a random
//! 96-bit nonce per value; stored as base64(nonce || ciphertext).

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use rand::rngs::OsRng;
use rand::RngCore;

pub fn encrypt(key: &[u8; 32], plaintext: &str) -> String {
    let cipher = Aes256Gcm::new(key.into());
    let mut nonce = [0u8; 12];
    OsRng.fill_bytes(&mut nonce);
    let ciphertext = cipher
        .encrypt(Nonce::from_slice(&nonce), plaintext.as_bytes())
        .expect("AES-GCM encryption cannot fail for in-memory input");
    let mut out = nonce.to_vec();
    out.extend_from_slice(&ciphertext);
    STANDARD.encode(out)
}

pub fn decrypt(key: &[u8; 32], encoded: &str) -> Option<String> {
    let raw = STANDARD.decode(encoded).ok()?;
    if raw.len() < 13 {
        return None;
    }
    let (nonce, ciphertext) = raw.split_at(12);
    let cipher = Aes256Gcm::new(key.into());
    let plain = cipher.decrypt(Nonce::from_slice(nonce), ciphertext).ok()?;
    String::from_utf8(plain).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_rejects_wrong_key() {
        let key = [7u8; 32];
        let sealed = encrypt(&key, "s3cret");
        assert_ne!(sealed, encrypt(&key, "s3cret"), "nonce must be random");
        assert_eq!(decrypt(&key, &sealed).as_deref(), Some("s3cret"));
        assert_eq!(decrypt(&[8u8; 32], &sealed), None);
        assert_eq!(decrypt(&key, "not base64!"), None);
    }
}
