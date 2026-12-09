use super::*;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::path::PathBuf;

const MAX_BYTES: usize = 16 * 1024 * 1024;

pub(super) struct Store {
    root: PathBuf,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Document<T> {
    version: u8,
    workspace: String,
    entries: T,
}

impl Store {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    fn path(&self, workspace: &str, name: &str) -> Result<PathBuf, Error> {
        if workspace.is_empty()
            || workspace.len() > 128
            || !workspace
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        {
            return Err(Error(400, "Invalid remote chat project."));
        }
        Ok(self.root.join(format!("{workspace}.{name}.json")))
    }

    pub fn load<T: DeserializeOwned + Default>(
        &self,
        workspace: &str,
        name: &str,
    ) -> Result<T, Error> {
        let path = self.path(workspace, name)?;
        let metadata = match std::fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.is_file() && metadata.len() <= MAX_BYTES as u64 => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(T::default()),
            _ => return Err(unavailable()),
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if metadata.permissions().mode() & 0o077 != 0 {
                return Err(unavailable());
            }
        }
        let _ = metadata;
        let bytes = std::fs::read(path).map_err(|_| unavailable())?;
        let document: Document<T> = serde_json::from_slice(&bytes).map_err(|_| unavailable())?;
        if document.version != 1 || document.workspace != workspace {
            return Err(unavailable());
        }
        Ok(document.entries)
    }

    pub fn save<T: Serialize>(
        &self,
        workspace: &str,
        name: &str,
        entries: &T,
    ) -> Result<(), Error> {
        let path = self.path(workspace, name)?;
        let mut directory = std::fs::DirBuilder::new();
        directory.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            directory.mode(0o700);
        }
        directory.create(&self.root).map_err(|_| unavailable())?;
        let bytes = serde_json::to_vec(&Document {
            version: 1,
            workspace: workspace.into(),
            entries,
        })
        .map_err(|_| unavailable())?;
        if bytes.len() > MAX_BYTES {
            return Err(unavailable());
        }
        crate::workspace_store::atomic_write(&path, &bytes).map_err(|_| unavailable())
    }
}

pub(super) fn unavailable() -> Error {
    Error(503, "Remote chat history could not be saved or loaded.")
}
