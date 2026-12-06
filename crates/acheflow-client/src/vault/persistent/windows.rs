use super::ERROR;
use std::path::{Path, PathBuf};
use windows_dpapi::{Scope, decrypt_data, encrypt_data};

pub(super) fn directory() -> Result<PathBuf, String> {
    let root = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or(ERROR)?;
    Ok(root.join("Acheflow").join("Credentials"))
}

pub(super) struct Protection;

impl Protection {
    pub(super) fn new(_: &Path) -> Result<Self, String> {
        Ok(Self)
    }

    pub(super) fn seal(&self, path: &Path, bytes: &[u8]) -> Result<Vec<u8>, String> {
        encrypt_data(bytes, Scope::User, Some(entropy(path)?)).map_err(|_| ERROR.into())
    }

    pub(super) fn open(&self, path: &Path, bytes: &[u8]) -> Result<Vec<u8>, String> {
        decrypt_data(bytes, Scope::User, Some(entropy(path)?)).map_err(|_| ERROR.into())
    }
}

fn entropy(path: &Path) -> Result<&[u8], String> {
    Ok(path.file_name().ok_or(ERROR)?.as_encoded_bytes())
}
