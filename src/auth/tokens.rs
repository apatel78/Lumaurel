//! Random tokens, keyed hashes and constant-time comparison.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

/// Without 0/O, 1/I/L and U, so codes are easy to read and type.
pub const CODE_ALPHABET: &[u8] = b"23456789ABCDEFGHJKMNPQRSTVWXYZ";
pub const CODE_GROUPS: usize = 3;
pub const CODE_GROUP_LEN: usize = 5;

pub fn random_bytes(n: usize) -> Vec<u8> {
    let mut b = vec![0u8; n];
    getrandom::fill(&mut b).expect("system random source");
    b
}

/// URL-safe random token with `bytes` bytes of entropy.
pub fn random(bytes: usize) -> String {
    URL_SAFE_NO_PAD.encode(random_bytes(bytes))
}

pub fn sha256_hex(value: &str) -> String {
    hex::encode(Sha256::digest(value.as_bytes()))
}

pub fn hmac_hex(key: &[u8], value: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("any key length");
    mac.update(value.as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

/// Constant-time comparison; hashes first so lengths never leak.
pub fn safe_equal(a: &str, b: &str) -> bool {
    let (x, y) = (Sha256::digest(a.as_bytes()), Sha256::digest(b.as_bytes()));
    x.ct_eq(&y).into()
}

/// A recovery code like "7KQ2M-XH9TC-4RZPB" (about 73 bits of entropy).
pub fn recovery_code() -> String {
    let groups: Vec<String> = (0..CODE_GROUPS)
        .map(|_| {
            (0..CODE_GROUP_LEN)
                .map(|_| {
                    // Rejection sampling keeps every character equally likely.
                    loop {
                        let b = random_bytes(1)[0];
                        if (b as usize) < 256 - 256 % CODE_ALPHABET.len() {
                            return CODE_ALPHABET[b as usize % CODE_ALPHABET.len()] as char;
                        }
                    }
                })
                .collect()
        })
        .collect();
    groups.join("-")
}

pub fn normalize_recovery_code(input: &str) -> String {
    input.to_uppercase().chars().filter(|c| !c.is_whitespace() && *c != '-').collect()
}

pub fn is_recovery_code(input: &str) -> bool {
    let n = normalize_recovery_code(input);
    n.len() == CODE_GROUPS * CODE_GROUP_LEN && n.bytes().all(|c| CODE_ALPHABET.contains(&c))
}

/// Recovery codes carry ~73 random bits, so a keyed hash is enough (no slow KDF needed).
pub fn code_digest(key: &[u8], code: &str) -> String {
    hmac_hex(key, &normalize_recovery_code(code))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_codes_are_readable_and_normalize() {
        let c = recovery_code();
        assert_eq!(c.len(), 17);
        assert!(is_recovery_code(&c));
        assert!(is_recovery_code(&c.to_lowercase().replace('-', " ")));
        assert!(!is_recovery_code("0OOOO-11111-IIIII"));
        assert_eq!(code_digest(b"k", &c), code_digest(b"k", &c.to_lowercase()));
        assert!(safe_equal("abc", "abc") && !safe_equal("abc", "abd"));
        assert_eq!(random(32).len(), 43);
    }
}
