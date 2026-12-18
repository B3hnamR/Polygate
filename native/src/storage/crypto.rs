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
