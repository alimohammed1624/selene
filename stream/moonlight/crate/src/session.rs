//! The secret of one stream session, and the counters that must never repeat under it.

use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Result, bail};
use openssl::cipher::Cipher;
use openssl::cipher_ctx::CipherCtx;

pub const TAG: usize = 16;
pub const NONCE: usize = 12;

/// The key from the launch request. Setup, control and video use it with AES-GCM, where a
/// repeated nonce would give the content away. So the counters live here, next to the key, and
/// go on when a client repeats a part of the connection setup.
pub struct SessionKey {
    pub key: [u8; 16],
    /// Start value for the audio encryption.
    pub key_id: u32,
    setup_out: AtomicU64,
    control_out: AtomicU64,
    video_out: AtomicU64,
}

impl std::fmt::Debug for SessionKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SessionKey(secret)")
    }
}

impl SessionKey {
    pub fn new(key: [u8; 16], key_id: u32) -> Self {
        Self { key, key_id, setup_out: AtomicU64::new(0), control_out: AtomicU64::new(0), video_out: AtomicU64::new(0) }
    }

    pub fn next_setup(&self) -> Result<u32> {
        next(&self.setup_out)
    }

    pub fn next_control(&self) -> Result<u32> {
        next(&self.control_out)
    }

    /// A nonce for one video packet: a counter and a mark no other stream uses.
    pub fn next_video(&self) -> [u8; NONCE] {
        let mut nonce = *b"\0\0\0\0\0\0\0\0SLNV";
        nonce[..8].copy_from_slice(&self.video_out.fetch_add(1, Ordering::Relaxed).to_le_bytes());
        nonce
    }
}

fn next(counter: &AtomicU64) -> Result<u32> {
    match u32::try_from(counter.fetch_add(1, Ordering::Relaxed)) {
        Ok(number) => Ok(number),
        Err(_) => bail!("this session's message numbers are used up"),
    }
}

/// Who may take part in a stream: packets from another address, or without the secret word from
/// the connection setup, are ignored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Invitation {
    pub ip: IpAddr,
    pub word: [u8; 16],
}

/// AES-128-GCM that keeps its context, for many small packets under one key.
pub struct Sealer {
    context: CipherCtx,
}

impl Sealer {
    pub fn new(key: &[u8; 16]) -> Result<Self> {
        let mut context = CipherCtx::new()?;
        context.encrypt_init(Some(Cipher::aes_128_gcm()), Some(key), None)?;
        Ok(Self { context })
    }

    /// Encrypts `data` where it is and returns the tag.
    pub fn seal(&mut self, nonce: &[u8; NONCE], data: &mut [u8]) -> Result<[u8; TAG]> {
        self.context.encrypt_init(None, None, Some(nonce))?;
        let length = data.len();
        self.context.cipher_update_inplace(data, length)?;
        self.context.cipher_final(&mut [])?;
        let mut tag = [0; TAG];
        self.context.tag(&mut tag)?;
        Ok(tag)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::aes_gcm_decrypt;

    #[test]
    fn sealed_packets_open_again() {
        let key = SessionKey::new([7; 16], 0);
        let mut sealer = Sealer::new(&key.key).unwrap();
        for length in [1, 16, 1392] {
            let (plain, nonce) = (vec![length as u8; length], key.next_video());
            let mut data = plain.clone();
            let tag = sealer.seal(&nonce, &mut data).unwrap();
            assert_ne!(data, plain);
            assert_eq!(aes_gcm_decrypt(&key.key, &nonce, &tag, &data).unwrap(), plain);
            data[0] ^= 1;
            assert!(aes_gcm_decrypt(&key.key, &nonce, &tag, &data).is_err());
        }
    }

    #[test]
    fn numbers_never_repeat() {
        let key = SessionKey::new([0; 16], 0);
        assert_ne!(key.next_video(), key.next_video());
        assert_eq!((key.next_control().unwrap(), key.next_control().unwrap()), (0, 1));
        key.control_out.store(u32::MAX.into(), Ordering::Relaxed);
        assert_eq!(key.next_control().unwrap(), u32::MAX);
        assert!(key.next_control().is_err());
        assert!(key.next_control().is_err());
    }
}
