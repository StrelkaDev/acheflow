//! Per-user encrypted native storage, including headless Linux services.
use super::store::Backend;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, OpenOptions, TryLockError},
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const ERROR: &str = "System credential storage is unavailable.";
const MAX_RECORD: u64 = 8 * 1024 * 1024;

#[cfg(target_os = "linux")]
#[path = "persistent/crypto.rs"]
mod crypto;
#[cfg(target_os = "windows")]
#[path = "persistent/windows.rs"]
mod crypto;

pub(super) struct System {
    directory: PathBuf,
    crypto: crypto::Protection,
}

impl System {
    fn record(&self, service: &str, key: &str) -> PathBuf {
        let mut digest = Sha256::new();
        digest.update(service.as_bytes());
        digest.update([0]);
        digest.update(key.as_bytes());
        self.directory
            .join(format!("{:x}.vault", digest.finalize()))
    }
}

impl Backend for System {
    fn read(&self, service: &str, key: &str) -> Result<Option<Vec<u8>>, String> {
        let path = self.record(service, key);
        read(&path)?
            .map(|bytes| self.crypto.open(&path, &bytes))
            .transpose()
    }

    fn write(&self, service: &str, key: &str, bytes: &[u8]) -> Result<(), String> {
        let path = self.record(service, key);
        let encrypted = self.crypto.seal(&path, bytes)?;
        if encrypted.len() as u64 > MAX_RECORD {
            return Err(ERROR.into());
        }
        replace(&path, &encrypted)
    }

    fn delete(&self, service: &str, key: &str) -> Result<(), String> {
        match fs::remove_file(self.record(service, key)) {
            Ok(()) => sync_directory(&self.directory),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            Err(_) => Err(ERROR.into()),
        }
    }
}

fn read(path: &Path) -> Result<Option<Vec<u8>>, String> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(ERROR.into()),
    };
    if !metadata.is_file() || metadata.len() > MAX_RECORD {
        return Err(ERROR.into());
    }
    check_permissions(&metadata)?;
    fs::read(path).map(Some).map_err(|_| ERROR.into())
}

fn replace(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let directory = path.parent().ok_or(ERROR)?;
    let mut temporary = tempfile::NamedTempFile::new_in(directory).map_err(|_| ERROR)?;
    temporary.write_all(bytes).map_err(|_| ERROR)?;
    temporary.as_file().sync_all().map_err(|_| ERROR)?;
    temporary.persist(path).map_err(|_| ERROR)?;
    sync_directory(directory)
}

fn sync_directory(path: &Path) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    fs::File::open(path)
        .and_then(|directory| directory.sync_all())
        .map_err(|_| ERROR)?;
    #[cfg(target_os = "windows")]
    let _ = path;
    Ok(())
}

fn check_permissions(metadata: &fs::Metadata) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o077 != 0 {
            return Err(ERROR.into());
        }
    }
    #[cfg(target_os = "windows")]
    let _ = metadata;
    Ok(())
}

pub(super) fn with_store<T>(
    operation: impl FnOnce(&System) -> Result<T, String>,
) -> Result<T, String> {
    with_directory(&crypto::directory()?, operation)
}

fn with_directory<T>(
    directory: &Path,
    operation: impl FnOnce(&System) -> Result<T, String>,
) -> Result<T, String> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .recursive(true)
        .create(directory)
        .map_err(|_| ERROR)?;
    let metadata = fs::symlink_metadata(directory).map_err(|_| ERROR)?;
    if !metadata.is_dir() {
        return Err(ERROR.into());
    }
    check_permissions(&metadata)?;

    let mut options = OpenOptions::new();
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let lock_path = directory.join("store.lock");
    let lock = options
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_path)
        .map_err(|_| ERROR)?;
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match lock.try_lock() {
            Ok(()) => break,
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => return Err(ERROR.into()),
        }
    }
    operation(&System {
        directory: directory.to_owned(),
        crypto: crypto::Protection::new(directory)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encrypted_records_survive_reopening_and_are_bound_to_the_key() {
        let temporary = tempfile::tempdir().unwrap();
        let directory = temporary.path().join("vault");
        let value = b"private OAuth refresh token";
        with_directory(&directory, |store| store.write("server", "first", value)).unwrap();
        with_directory(&directory, |store| {
            assert_eq!(store.read("server", "first")?.as_deref(), Some(&value[..]));
            let path = store.record("server", "first");
            let encrypted = fs::read(path).unwrap();
            assert!(!encrypted.windows(value.len()).any(|part| part == value));
            replace(&store.record("server", "second"), &encrypted)?;
            assert!(store.read("server", "second").is_err());
            store.delete("server", "first")?;
            assert!(store.read("server", "first")?.is_none());
            Ok(())
        })
        .unwrap();
    }
}
