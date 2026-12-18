//! Compatibility with the worker's AES-GCM envelope: nonce, detached tag, ciphertext.
use ring::{aead, hmac};
use std::io;

pub(super) fn corrupt() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Cannot verify the v2 vault. Restore a matching key, settings and provider directory.",
    )
}

pub(super) fn open(key: &[u8], mut bytes: Vec<u8>) -> io::Result<Vec<u8>> {
    if bytes.len() < 28 {
        return Err(corrupt());
    }
    let nonce = aead::Nonce::try_assume_unique_for_key(&bytes[..12]).map_err(|_| corrupt())?;
    bytes.drain(..12);
    bytes.rotate_left(16);
    let key = aead::UnboundKey::new(&aead::AES_256_GCM, key).map_err(|_| corrupt())?;
    let len = aead::LessSafeKey::new(key)
        .open_in_place(nonce, aead::Aad::empty(), &mut bytes)
        .map_err(|_| corrupt())?
        .len();
    bytes.truncate(len);
    Ok(bytes)
}

pub(super) fn derive(master: &[u8], folder: &str) -> hmac::Tag {
    let key = hmac::Key::new(hmac::HMAC_SHA256, master);
    hmac::sign(&key, format!("provider-v2/{folder}").as_bytes())
}

pub(super) fn revision(key: &[u8], plaintext: &[u8]) -> String {
    use std::fmt::Write;
    let key = hmac::Key::new(hmac::HMAC_SHA256, key);
    let mut ctx = hmac::Context::with_key(&key);
    ctx.update(b"revision/");
    ctx.update(plaintext);
    let mut result = String::with_capacity(64);
    for b in ctx.sign().as_ref() {
        write!(result, "{b:02x}").expect("writing to a string");
    }
    result
}

pub(super) fn seal(key: &[u8], plaintext: &[u8]) -> io::Result<Vec<u8>> {
    use ring::rand::{SecureRandom, SystemRandom};
    let mut nonce = [0u8; 12];
    SystemRandom::new()
        .fill(&mut nonce)
        .map_err(|_| corrupt())?;
    let key = aead::UnboundKey::new(&aead::AES_256_GCM, key).map_err(|_| corrupt())?;
    let mut out = Vec::with_capacity(28 + plaintext.len());
    out.extend_from_slice(&nonce);
    out.resize(28, 0);
    out.extend_from_slice(plaintext);
    let tag = aead::LessSafeKey::new(key)
        .seal_in_place_separate_tag(
            aead::Nonce::assume_unique_for_key(nonce),
            aead::Aad::empty(),
            &mut out[28..],
        )
        .map_err(|_| corrupt())?;
    out[12..28].copy_from_slice(tag.as_ref());
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn encrypted_envelope_matches_worker_layout() {
        let key = [42; 32];
        for plain in [b"".as_slice(), b"fixture payload".as_slice()] {
            let mut raw = seal(&key, plain).unwrap();
            assert_eq!(raw.len(), 28 + plain.len());
            assert_ne!(raw, seal(&key, plain).unwrap());
            assert_eq!(open(&key, raw.clone()).unwrap(), plain);
            raw[12] ^= 1;
            assert!(open(&key, raw).is_err());
        }
    }
}
