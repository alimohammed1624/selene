//! Only with the feature `lab`: knobs for protocol experiments, deliberate faults, and a log of
//! decrypted control messages. Not part of a product build.

use std::collections::HashMap;
use std::sync::OnceLock;

/// The value of `name` in the environment variable SELENE_LAB ("name=1;other=0x20").
pub fn knob(name: &str, normal: i64) -> i64 {
    static KNOBS: OnceLock<HashMap<String, i64>> = OnceLock::new();
    let knobs = KNOBS.get_or_init(|| {
        let text = std::env::var("SELENE_LAB").unwrap_or_default();
        text.split(';')
            .filter_map(|part| part.split_once('='))
            .filter_map(|(name, value)| {
                let value = value.trim();
                let number = match value.strip_prefix("0x") {
                    Some(hex) => i64::from_str_radix(hex, 16),
                    None => value.parse(),
                };
                Some((name.trim().to_owned(), number.ok()?))
            })
            .collect()
    });
    knobs.get(name).copied().unwrap_or(normal)
}

/// Prints bytes for the experiment log when the knob `dump` is set.
pub fn dump(what: &str, data: &[u8]) {
    if knob("dump", 0) != 0 {
        eprintln!("LAB {what} {} {}", data.len(), crate::crypto::hex_encode(data));
    }
}

/// Finds the 12-byte nonce another program used, from a GCM message and the known key. GCM's tag
/// is GHASH(ciphertext) XOR AES(nonce || 1), so AES can be undone with the key. None when the
/// guess where tag and ciphertext lie is wrong, or the nonce wasn't 12 bytes long.
pub fn recover_nonce(key: &[u8; 16], tag: &[u8], sealed: &[u8]) -> Option<[u8; 12]> {
    let aes = |block: u128, back: bool| {
        let run = if back { crate::crypto::aes_ecb_decrypt } else { crate::crypto::aes_ecb_encrypt };
        Some(u128::from_be_bytes(run(key, &block.to_be_bytes()).ok()?.get(..16)?.try_into().ok()?))
    };
    let multiply = |x: u128, mut y: u128| {
        let mut product = 0;
        for bit in (0..128).rev() {
            if x >> bit & 1 != 0 {
                product ^= y;
            }
            y = (y >> 1) ^ if y & 1 != 0 { 0xE1 << 120 } else { 0 };
        }
        product
    };
    let factor = aes(0, false)?;
    let mut hash = 0;
    for part in sealed.chunks(16) {
        let mut block = [0; 16];
        block[..part.len()].copy_from_slice(part);
        hash = multiply(hash ^ u128::from_be_bytes(block), factor);
    }
    hash = multiply(hash ^ (sealed.len() as u128 * 8), factor);
    let start = aes(hash ^ u128::from_be_bytes(tag.try_into().ok()?), true)?.to_be_bytes();
    (start[12..] == [0, 0, 0, 1]).then(|| start[..12].try_into().expect("12 bytes"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn nonce_comes_back() {
        let (key, nonce) = ([9; 16], *b"any 12 bytes");
        let (tag, sealed) = crate::crypto::aes_gcm_encrypt(&key, &nonce, &[3; 41]).unwrap();
        assert_eq!(super::recover_nonce(&key, &tag, &sealed), Some(nonce));
        assert_eq!(super::recover_nonce(&key, &tag, &sealed[1..]), None);
    }
}
