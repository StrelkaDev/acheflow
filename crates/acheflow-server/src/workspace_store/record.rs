//! Private server storage. Never use these records as a portable project export:
//! source and output definitions may include stream keys.
use acheflow_extension_api::client_execution::CapabilityGrant;
use acheflow_media_api::{
    server_provider::ServerIntegration,
    server_workspace::{ProjectId, SharedExecutorRules, WorkspaceId},
    workspace::{ExtensionSettings, Scene, Source, Stream, Workspace},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const VERSION: u32 = 3;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Record {
    version: u32,
    server_id: String,
    revision: u64,
    state: State,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum State {
    Empty,
    Active(Box<Configuration>),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Configuration {
    host: HostSettings,
    workspace: WorkspaceRecord,
    project: ProjectRecord,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct HostSettings {
    callback_proxy_url: String,
    extensions: BTreeMap<String, ExtensionSettings>,
    server_integrations: BTreeMap<String, ServerIntegration>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkspaceRecord {
    id: WorkspaceId,
    active_project_id: ProjectId,
    name: String,
    channel_permissions: Vec<CapabilityGrant>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectRecord {
    definition: acheflow_media_api::projects::ProjectData,
    workspace_id: WorkspaceId,
    id: ProjectId,
    revision: u64,
    executor_rules: SharedExecutorRules,
    horizontal: Stream,
    vertical: Stream,
    sources: Vec<Source>,
    scenes: Vec<Scene>,
    horizontal_scene: Option<u32>,
    vertical_scene: Option<u32>,
}

impl Record {
    pub(super) fn new(
        server_id: &str,
        revision: u64,
        workspace: Option<&Workspace>,
    ) -> Result<Self, String> {
        let state = match workspace {
            None => State::Empty,
            Some(w) => {
                if w.edit_revision != revision
                    || !w.server_url.is_empty()
                    || !w.client_extensions.is_empty()
                    || !w.client_callback_proxy_url.is_empty()
                {
                    return Err("Invalid saved workspace configuration.".into());
                }
                crate::live::validate(w)?;
                State::Active(Box::new(Configuration::from_workspace(w.clone())?))
            }
        };
        Ok(Self {
            version: VERSION,
            server_id: server_id.into(),
            revision,
            state,
        })
    }

    pub(super) fn decode(
        bytes: &[u8],
        server_id: &str,
    ) -> Result<(u64, Option<Workspace>), String> {
        let record: Self = serde_json::from_slice(bytes).map_err(|_| {
            // Read only the header for a useful error when the shape is obsolete.
            #[derive(Deserialize)]
            struct Header {
                version: u32,
            }
            match serde_json::from_slice::<Header>(bytes) {
                Ok(header) if header.version != VERSION => unsupported(header.version),
                _ => "Invalid saved workspace record.".into(),
            }
        })?;
        if record.version != VERSION {
            return Err(unsupported(record.version));
        }
        if record.server_id != server_id {
            return Err("Saved workspace belongs to a different server.".into());
        }
        let workspace = match record.state {
            State::Empty => None,
            State::Active(data) => Some(data.into_workspace(record.revision)?),
        };
        Ok((record.revision, workspace))
    }
}

fn unsupported(version: u32) -> String {
    format!(
        "Unsupported workspace store v{version}. This server requires v{VERSION}. Move the workspace file aside to start with an empty store."
    )
}

impl Configuration {
    fn from_workspace(w: Workspace) -> Result<Self, String> {
        let id = WorkspaceId::try_from(w.id)?;
        Ok(Self {
            host: HostSettings {
                callback_proxy_url: w.callback_proxy_url,
                extensions: w.extensions,
                server_integrations: w.server_integrations,
            },
            workspace: WorkspaceRecord {
                id: id.clone(),
                active_project_id: w.project_id.clone(),
                name: w.name,
                channel_permissions: w.client_capabilities,
            },
            project: ProjectRecord {
                id: w.project_id,
                definition: w.project,
                workspace_id: id,
                revision: w.edit_revision,
                executor_rules: w.executor_rules,
                horizontal: w.horizontal,
                vertical: w.vertical,
                sources: w.sources,
                scenes: w.scenes,
                horizontal_scene: w.horizontal_scene,
                vertical_scene: w.vertical_scene,
            },
        })
    }

    fn into_workspace(self, revision: u64) -> Result<Workspace, String> {
        let project = self.project;
        if project.workspace_id != self.workspace.id
            || project.id != self.workspace.active_project_id
            || project.revision != revision
        {
            return Err("Invalid saved project identity or revision.".into());
        }
        // The existing runtime/API DTO has its own independent schema version.
        let mut workspace = Workspace {
            version: 1,
            edit_revision: project.revision,
            id: self.workspace.id.as_str().into(),
            project_id: project.id,
            project: project.definition,
            name: self.workspace.name,
            server_url: String::new(),
            client_callback_proxy_url: String::new(),
            client_extensions: BTreeMap::new(),
            callback_proxy_url: self.host.callback_proxy_url,
            extensions: self.host.extensions,
            server_integrations: self.host.server_integrations,
            client_capabilities: self.workspace.channel_permissions,
            executor_rules: project.executor_rules,
            horizontal: project.horizontal,
            vertical: project.vertical,
            sources: project.sources,
            scenes: project.scenes,
            horizontal_scene: project.horizontal_scene,
            vertical_scene: project.vertical_scene,
        };
        workspace.migrate_spatial();
        crate::live::validate(&workspace)?;
        Ok(workspace)
    }
}

#[cfg(test)]
mod tests;
