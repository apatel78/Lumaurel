//! AES-256-GCM for provider credentials (SimpleFIN access URL, Plaid tokens).
//! Format "v1.iv.tag.ciphertext" (base64url). The associated data binds a value
//! to its purpose, so it can't be moved to another use and still decrypt.

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};

pub const AAD_SIMPLEFIN: &str = "connection:simplefin";
pub const AAD_PLAID: &str = "connection:plaid";
pub const AAD_PLAID_KEYS: &str = "settings:plaid-keys";

fn key(raw: Option<&str>) -> Result<Aes256Gcm, String> {
    let raw = raw.ok_or("ENCRYPTION_KEY is not set. Generate one with: openssl rand -base64 32")?;
    let k = STANDARD.decode(raw.trim()).map_err(|_| "ENCRYPTION_KEY must be 32 bytes, base64-encoded")?;
    if k.len() != 32 {
        return Err("ENCRYPTION_KEY must be 32 bytes, base64-encoded".into());
    }
    Ok(Aes256Gcm::new_from_slice(&k).expect("32-byte key"))
}

pub fn encrypt(encryption_key: Option<&str>, plaintext: &str, aad: &str) -> Result<String, String> {
    let cipher = key(encryption_key)?;
    let mut iv = [0u8; 12];
    getrandom::fill(&mut iv).map_err(|e| e.to_string())?;
    let out = cipher
        .encrypt(Nonce::from_slice(&iv), Payload { msg: plaintext.as_bytes(), aad: aad.as_bytes() })
        .map_err(|_| "Encryption failed")?;
    let (ct, tag) = out.split_at(out.len() - 16);
    Ok(["v1".to_string(), URL_SAFE_NO_PAD.encode(iv), URL_SAFE_NO_PAD.encode(tag), URL_SAFE_NO_PAD.encode(ct)].join("."))
}

pub fn decrypt(encryption_key: Option<&str>, boxed: &str, aad: &str) -> Result<String, String> {
    let cipher = key(encryption_key)?;
    let bad = || "The saved bank keys can't be read. ENCRYPTION_KEY has changed since they were saved: put the old one back, or connect again".to_string();
    let parts: Vec<&str> = boxed.split('.').collect();
    if parts.len() != 4 || parts[0] != "v1" {
        return Err("Unrecognized encrypted value".into());
    }
    let iv = URL_SAFE_NO_PAD.decode(parts[1]).map_err(|_| bad())?;
    let tag = URL_SAFE_NO_PAD.decode(parts[2]).map_err(|_| bad())?;
    let mut ct = URL_SAFE_NO_PAD.decode(parts[3]).map_err(|_| bad())?;
    if iv.len() != 12 || tag.len() != 16 {
        return Err(bad());
    }
    ct.extend_from_slice(&tag);
    let plain = cipher.decrypt(Nonce::from_slice(&iv), Payload { msg: &ct, aad: aad.as_bytes() }).map_err(|_| bad())?;
    String::from_utf8(plain).map_err(|_| bad())
}

#[cfg(test)]
mod tests {
    use super::*;
    const KEY: Option<&str> = Some("MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=");

    #[test]
    fn encrypts_stored_credentials_and_refuses_the_wrong_context() {
        let enc = encrypt(KEY, "https://u:p@example.test", AAD_SIMPLEFIN).unwrap();
        assert!(!enc.contains("example"));
        assert_eq!(decrypt(KEY, &enc, AAD_SIMPLEFIN).unwrap(), "https://u:p@example.test");
        assert!(decrypt(KEY, &enc, AAD_PLAID).is_err());
        assert!(encrypt(None, "x", AAD_PLAID).is_err());
    }
}
