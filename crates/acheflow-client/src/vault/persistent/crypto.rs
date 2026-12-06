use super::{ERROR, read, replace};
use openssl::symm::{Cipher, decrypt_aead, encrypt_aead};
use std::path::{Path, PathBuf};

const NONCE: usize = 12;
const TAG: usize = 16;

pub(super) fn directory() -> Result<PathBuf, String> {
    let root = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state")))
        .filter(|path| path.is_absolute())
        .ok_or(ERROR)?;
    Ok(root.join("acheflow/credentials"))
}

pub(super) struct Protection([u8; 32]);

impl Protection {
    pub(super) fn new(directory: &Path) -> Result<Self, String> {
        let path = directory.join("vault.key");
        if let Some(key) = read(&path)? {
            return Ok(Self(key.try_into().map_err(|_| ERROR)?));
        }
        let mut key = [0; 32];
        getrandom::getrandom(&mut key).map_err(|_| ERROR)?;
        replace(&path, &key)?;
        Ok(Self(key))
    }

    pub(super) fn seal(&self, path: &Path, bytes: &[u8]) -> Result<Vec<u8>, String> {
        let mut nonce = [0; NONCE];
        getrandom::getrandom(&mut nonce).map_err(|_| ERROR)?;
        let mut tag = [0; TAG];
        let ciphertext = encrypt_aead(
            Cipher::aes_256_gcm(),
            &self.0,
            Some(&nonce),
            path.file_name().ok_or(ERROR)?.as_encoded_bytes(),
            bytes,
            &mut tag,
        )
        .map_err(|_| ERROR)?;
        let mut result = Vec::with_capacity(NONCE + TAG + ciphertext.len());
        result.extend(nonce);
        result.extend(tag);
        result.extend(ciphertext);
        Ok(result)
    }

    pub(super) fn open(&self, path: &Path, bytes: &[u8]) -> Result<Vec<u8>, String> {
        let (nonce, remaining) = bytes.split_at_checked(NONCE).ok_or(ERROR)?;
        let (tag, ciphertext) = remaining.split_at_checked(TAG).ok_or(ERROR)?;
        decrypt_aead(
            Cipher::aes_256_gcm(),
            &self.0,
            Some(nonce),
            path.file_name().ok_or(ERROR)?.as_encoded_bytes(),
            ciphertext,
            tag,
        )
        .map_err(|_| ERROR.into())
    }
}
