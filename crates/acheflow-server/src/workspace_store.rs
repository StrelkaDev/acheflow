mod record;
#[cfg(test)]
mod tests;
use acheflow_media_api::workspace::Workspace;
use record::Record;
use std::{
    fs::OpenOptions,
    io::Write,
    path::{Path, PathBuf},
};

pub(crate) struct Store {
    path: PathBuf,
    server_id: String,
}
const MAX_RECORD_BYTES: usize = 2 * 1024 * 1024;

impl Store {
    pub fn open(path: PathBuf, server_id: &str) -> Result<Self, String> {
        std::fs::create_dir_all(
            path.parent()
                .ok_or("Invalid workspace storage directory.")?,
        )
        .map_err(|_| "Cannot open workspace storage directory.")?;
        Ok(Self {
            path,
            server_id: server_id.into(),
        })
    }
    pub(crate) fn execution_directory(&self) -> PathBuf {
        self.path.with_extension("executions")
    }

    pub fn load(&self) -> Result<(u64, Option<Workspace>), String> {
        let Some(bytes) = Self::read_bytes(&self.path)? else {
            return Ok((0, None));
        };
        Record::decode(&bytes, &self.server_id)
    }

    fn read_bytes(path: &Path) -> Result<Option<Vec<u8>>, String> {
        let metadata = match std::fs::symlink_metadata(path) {
            Ok(metadata) => metadata,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err("Cannot read saved workspace.".into()),
        };
        if !metadata.is_file() || metadata.len() > MAX_RECORD_BYTES as u64 {
            return Err("Invalid saved workspace file.".into());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if metadata.permissions().mode() & 0o077 != 0 {
                return Err("Saved workspace must have private permissions (0600).".into());
            }
        }
        std::fs::read(path)
            .map(Some)
            .map_err(|_| "Cannot read saved workspace.".into())
    }

    pub fn save(
        &self,
        revision: u64,
        workspace: Option<&Workspace>,
        expected: Option<&Workspace>,
    ) -> Result<(), String> {
        let record = Record::new(&self.server_id, revision, workspace)?;
        let bytes = serde_json::to_vec(&record).map_err(|_| "Cannot encode workspace.")?;
        if bytes.len() > MAX_RECORD_BYTES {
            return Err("Saved workspace exceeds 2 MiB.".into());
        }
        // Runtime::commit serializes writes. Refuse stale saves and never replace
        // a file this server cannot open, even if it changed after startup.
        if let Some(current) = Self::read_bytes(&self.path)
            .map_err(|error| format!("Could not save workspace. {error}"))?
        {
            let (previous, saved) = Record::decode(&current, &self.server_id)?;
            if previous.checked_add(1) != Some(revision)
                || saved.as_ref().map(Workspace::target) != expected.map(Workspace::target)
            {
                return Err("conflict: saved workspace revision changed.".into());
            }
        } else if expected.is_some() {
            return Err("conflict: saved project disappeared.".into());
        }
        atomic_write(&self.path, &bytes)
    }
}
pub(crate) fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut random = [0; 16];
    openssl::rand::rand_bytes(&mut random).map_err(|_| "Cannot create workspace save.")?;
    let suffix: String = random.iter().map(|b| format!("{b:02x}")).collect();
    let temporary = path.with_extension(format!("{suffix}.tmp"));
    let mut options = OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(&temporary)
        .map_err(|_| "Cannot create workspace save.")?;
    let result = (|| {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(temporary);
    }
    result.map_err(|_| "Could not save workspace; configuration was not changed.".into())
}
