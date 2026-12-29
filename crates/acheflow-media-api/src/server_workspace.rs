mod identity;
mod layout;
pub use identity::{ProjectId, WorkspaceId};

use crate::{
    visual::ChatSource,
    workspace::{Resolution, Scene, Workspace},
};
use acheflow_extension_api::{
    client_execution::CapabilityGrant,
    integration::{valid_id, valid_provider_id},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectTarget {
    pub workspace_id: String,
    pub project_id: ProjectId,
}

impl ProjectTarget {
    pub fn matches(&self, workspace: &Workspace) -> bool {
        self.workspace_id == workspace.id && self.project_id == workspace.project_id
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceSummary {
    pub id: String,
    pub project_id: ProjectId,
    pub name: String,
}
impl WorkspaceSummary {
    pub fn target(&self) -> ProjectTarget {
        ProjectTarget {
            workspace_id: self.id.clone(),
            project_id: self.project_id.clone(),
        }
    }
}

/// Version of the saved project on one server, independent of membership revisions.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SavedProject {
    pub revision: u64,
    pub summary: Option<WorkspaceSummary>,
}
// Full configuration is returned only to a device with every Apply permission.
// No Debug: configurations can contain ingest and output keys.
#[derive(Clone, Serialize, Deserialize)]
pub struct WorkspaceState {
    /// The server provides network services without a local studio or executors.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub infrastructure_only: bool,
    pub server_id: String,
    pub revision: u64,
    pub summary: Option<WorkspaceSummary>,
    pub workspace: Option<Workspace>,
    /// Redacted display projection; never a source for Apply or account authorization.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<Workspace>,
}
impl WorkspaceState {
    pub fn validate_identity(&self) -> Result<(), &'static str> {
        match (&self.summary, &self.workspace, &self.view) {
            (None, None, None) => Ok(()),
            (Some(summary), Some(w), None) | (Some(summary), None, Some(w))
                if summary.target().matches(w) && w.edit_revision == self.revision =>
            {
                Ok(())
            }
            _ => Err("Invalid server workspace identity or revision."),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportWorkspace {
    /// Explicit null means the server must have no active project.
    #[serde(deserialize_with = "Option::deserialize")]
    pub expected_project: Option<ProjectTarget>,
    pub expected_revision: u64,
    pub workspace: Workspace,
}

/// Portable layout. Host-specific settings have no fields in this document.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SharedProject {
    pub project_id: ProjectId,
    pub version: u32,
    pub id: String,
    pub name: String,
    pub horizontal: SharedCanvas,
    pub vertical: SharedCanvas,
    pub sources: Vec<SharedSource>,
    pub scenes: Vec<Scene>,
    pub horizontal_scene: Option<u32>,
    pub vertical_scene: Option<u32>,
    /// Absent in older saved copies, which leave the destination rules unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executor_rules: Option<SharedExecutorRules>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum SharedExecutorRules {
    #[default]
    Local,
    Restricted {
        grants: Vec<CapabilityGrant>,
    },
}

impl SharedExecutorRules {
    pub fn is_local(&self) -> bool {
        matches!(self, Self::Local)
    }

    pub fn grants(&self) -> Option<&[CapabilityGrant]> {
        match self {
            Self::Local => None,
            Self::Restricted { grants } => Some(grants),
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        let Some(grants) = self.grants() else {
            return Ok(());
        };
        let mut identities = BTreeSet::new();
        if grants.len() > 64
            || grants.iter().any(|grant| {
                !valid_provider_id(&grant.provider)
                    || !valid_id(&grant.account_id, 128)
                    || !valid_id(&grant.channel_id, 128)
                    || !identities.insert((&grant.provider, &grant.account_id, &grant.channel_id))
            })
        {
            return Err("Invalid or duplicate shared account and channel rule.".into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SavedExecutorRules {
    pub project_id: ProjectId,
    pub workspace_id: String,
    pub revision: u64,
    pub rules: SharedExecutorRules,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SharedCanvas {
    pub base: Resolution,
    pub fps: u32,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SharedSource {
    pub id: u32,
    pub name: String,
    pub resolution: Resolution,
    pub kind: SharedSourceKind,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum SharedSourceKind {
    Rtmp {},
    Srt {},
    Camera {},
    Microphone {},
    ApplicationAudio {},
    AudioIndicator {
        appearance: crate::visual::AudioIndicatorSource,
    },
    Arcade {},
    StaticImage {
        appearance: crate::visual::StaticImageSource,
    },
    Chat {
        appearance: ChatSource,
    },
    Extension {
        extension_id: String,
        type_id: String,
        css: String,
    },
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectExport {
    pub revision: u64,
    pub project: SharedProject,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectTransfer {
    pub project_id: ProjectId,
    pub coordinator_id: String,
    pub workspace_id: String,
    pub source_revision: u64,
    pub fingerprint: String,
    pub target_revision: u64,
    pub copy_revision: u64,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct ProjectTransferReview {
    pub transfer: ProjectTransfer,
    pub project: WorkspaceSummary,
    pub scenes: Vec<String>,
    pub sources: Vec<String>,
    pub missing_bindings: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executor_rules: Option<SharedExecutorRules>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ProjectCopySummary {
    pub project: WorkspaceSummary,
    pub revision: u64,
    pub coordinator_id: String,
    pub source_revision: u64,
    pub can_restore: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectCopyRequest {
    pub project_id: ProjectId,
    pub workspace_id: String,
    pub copy_revision: u64,
    pub target_revision: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApplyProjectCopy {
    pub project_id: ProjectId,
    pub workspace_id: String,
    pub copy_revision: u64,
    pub target_revision: u64,
    #[serde(default)]
    pub bindings: Vec<ProjectSourceBinding>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectSourceBinding {
    pub source_id: u32,
    pub local_source_id: Option<u32>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ProjectSourceBindingPlan {
    pub source: ProjectSourceChoice,
    pub kind: ProjectSourceType,
    pub required: bool,
    pub selected: Option<u32>,
    pub choices: Vec<ProjectSourceChoice>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectSourceType {
    Rtmp,
    Srt,
    Camera,
    Microphone,
    ApplicationAudio,
    AudioIndicator,
    Arcade,
    StaticImage,
    Chat,
    Extension,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ProjectSourceChoice {
    pub id: u32,
    pub name: String,
}

/// Management-only comparison; never publish this secret-dependent hash to viewers.
pub fn fingerprint(workspace: &Workspace) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    let mut config = workspace.server_configuration();
    config.migrate_spatial();
    config.edit_revision = 0;
    config.server_url.clear();
    let bytes =
        serde_json::to_vec(&config).map_err(|_| "Cannot compare workspace configuration.")?;
    Ok(Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// Shared editing never changes a host's installed project or executor policy.
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum CatalogOperation {
    Publish {
        project_id: ProjectId,
        local_revision: u64,
    },
    List,
    Open {
        project_id: ProjectId,
    },
    Save {
        expected_revision: u64,
        project: Box<SharedProject>,
    },
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogEntry {
    pub project_id: ProjectId,
    pub name: String,
    pub revision: u64,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectCatalog {
    pub local_revision: u64,
    pub preview: Option<CatalogPreview>,
    pub version: u32,
    pub workspace_id: String,
    pub revision: u64,
    pub entries: Vec<CatalogEntry>,
    pub selected: Option<ProjectExport>,
    pub bindings: Vec<ProjectSourceBindingPlan>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogRequest {
    pub version: u32,
    pub workspace_id: String,
    pub operation: CatalogOperation,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogPreview {
    pub name: String,
    pub orientation: crate::workspace::Orientation,
    pub base: Resolution,
    pub fps: u32,
    pub project_id: ProjectId,
    pub revision: u64,
    pub scene_id: u32,
    pub run_id: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreviewRequest {
    pub workspace_id: String,
    pub project_id: ProjectId,
    pub revision: u64,
    pub local_revision: u64,
    pub scene_id: u32,
    pub bindings: Vec<ProjectSourceBinding>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StopPreview {
    pub workspace_id: String,
    pub run_id: String,
}
