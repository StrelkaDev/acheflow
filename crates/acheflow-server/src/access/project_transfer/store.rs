use super::{Error, MAX_EXPORT_BYTES, ProjectCopySummary, ProjectExport, Result, WorkspaceSummary};
use acheflow_media_api::server_workspace::ProjectId;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub(super) struct Store(pub PathBuf);

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CopyRecord {
    pub version: u8,
    pub revision: u64,
    pub current: Snapshot,
    pub previous: Option<Snapshot>,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Snapshot {
    pub coordinator_id: String,
    pub export: ProjectExport,
}

impl CopyRecord {
    pub fn summary(&self) -> ProjectCopySummary {
        let project = &self.current.export.project;
        ProjectCopySummary {
            project: WorkspaceSummary {
                project_id: project.project_id.clone(),
                id: project.id.clone(),
                name: project.name.clone(),
            },
            revision: self.revision,
            coordinator_id: self.current.coordinator_id.clone(),
            source_revision: self.current.export.revision,
            can_restore: self.previous.is_some(),
        }
    }
}

fn unavailable() -> Error {
    Error(503, "Saved project copies are unavailable.")
}

impl Store {
    fn path(&self, id: &str, project: &ProjectId) -> Result<PathBuf> {
        if id.is_empty()
            || id.len() > 128
            || !id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        {
            return Err(Error(400, "Invalid workspace identity."));
        }
        Ok(self.0.join(format!("{id}.{project}.json")))
    }

    pub fn load(&self, id: &str, project: &ProjectId) -> Result<Option<CopyRecord>> {
        let path = self.path(id, project)?;
        let metadata = match std::fs::symlink_metadata(&path) {
            Ok(metadata)
                if metadata.is_file() && metadata.len() <= (MAX_EXPORT_BYTES as u64) * 3 =>
            {
                metadata
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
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
        let record: CopyRecord =
            serde_json::from_slice(&std::fs::read(path).map_err(|_| unavailable())?)
                .map_err(|_| unavailable())?;
        if record.version != 2
            || record.revision == 0
            || record.current.export.project.id != id
            || &record.current.export.project.project_id != project
            || record.previous.as_ref().is_some_and(|snapshot| {
                snapshot.export.project.id != id || &snapshot.export.project.project_id != project
            })
        {
            return Err(unavailable());
        }
        Ok(Some(record))
    }

    pub fn list(&self) -> Result<Vec<ProjectCopySummary>> {
        let paths = match std::fs::read_dir(&self.0) {
            Ok(paths) => paths,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(_) => return Err(unavailable()),
        };
        let mut copies = Vec::new();
        for entry in paths {
            let path = entry.map_err(|_| unavailable())?.path();
            if path.extension().and_then(|ext| ext.to_str()) == Some("json")
                && let Some(id) = path.file_stem().and_then(|id| id.to_str())
                && let Some((id, project)) = id.rsplit_once('.')
                && let Some(record) = self.load(
                    id,
                    &ProjectId::try_from(project.to_owned()).map_err(|_| unavailable())?,
                )?
            {
                copies.push(record.summary());
            }
        }
        copies.sort_by(|left, right| {
            left.project
                .name
                .cmp(&right.project.name)
                .then(left.project.id.cmp(&right.project.id))
                .then(left.project.project_id.cmp(&right.project.project_id))
        });
        Ok(copies)
    }

    pub fn save(&self, record: &CopyRecord) -> Result<ProjectCopySummary> {
        let path = self.path(
            &record.current.export.project.id,
            &record.current.export.project.project_id,
        )?;
        let mut directory = std::fs::DirBuilder::new();
        directory.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            directory.mode(0o700);
        }
        directory.create(&self.0).map_err(|_| unavailable())?;
        let bytes = serde_json::to_vec(record).map_err(|_| unavailable())?;
        if bytes.len() > MAX_EXPORT_BYTES * 3 {
            return Err(unavailable());
        }
        crate::workspace_store::atomic_write(&path, &bytes).map_err(|_| unavailable())?;
        Ok(record.summary())
    }
}
