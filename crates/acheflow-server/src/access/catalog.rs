use super::*;
use acheflow_media_api::{
    project_events::RunTransition,
    server_workspace::{CatalogPreview, PreviewRequest, StopPreview},
};

pub(super) const PREVIEW: &str = "/api/server-membership/project-catalog/preview";
pub(super) const STOP: &str = "/api/server-membership/project-catalog/stop";

use acheflow_media_api::server_workspace::{CatalogOperation, CatalogRequest, ProjectCatalog};
use anchor_transport::chat::{self, Request as PeerRequest, Response as PeerResponse};

pub(super) const PATH: &str = "/api/server-membership/project-catalog";

pub(super) async fn handle(
    State(access): State<Arc<Access>>,
    Extension(grant): Extension<DeviceGrant>,
    Json(query): Json<CatalogRequest>,
) -> Result<Json<ProjectCatalog>, Error> {
    if query.version != 1 {
        return Err(Error(422, "Unsupported project catalog version."));
    }
    let target = match &query.operation {
        CatalogOperation::List => None,
        CatalogOperation::Publish { project_id, .. } | CatalogOperation::Open { project_id } => {
            Some(project_id.clone())
        }
        CatalogOperation::Save { project, .. } => Some(project.project_id.clone()),
    };
    let workspace = &query.workspace_id;
    let authorize = || {
        if let Some(id) = &target {
            grant
                .for_target(id.clone())
                .filter(Principal::workspace_management)
                .ok_or_else(denied)?;
        }
        grant
            .current()
            .filter(Principal::workspace_management)
            .ok_or_else(denied)
    };
    authorize()?;
    if !access.host.owns(workspace) || access.registry.workspace_group(workspace).is_none() {
        return Err(Error(409, "Workspace quorum is not configured."));
    }
    let operation = match query.operation {
        CatalogOperation::Publish {
            project_id,
            local_revision,
        } => {
            let (revision, local) = access.host.runtime.saved_state();
            let local = local
                .filter(|w| {
                    w.id == *workspace && w.project_id == project_id && revision == local_revision
                })
                .ok_or(Error(409, "Local project changed."))?;
            let mut project = project_transfer::layout::export(&local);
            project.executor_rules = None;
            CatalogOperation::Save {
                expected_revision: 0,
                project: Box::new(project),
            }
        }
        operation => operation,
    };
    let mut peers = if let Some((id, voters)) = workspace_quorum::current_voters(&access)
        && id == *workspace
    {
        voters.server_ids
    } else {
        let group = access
            .registry
            .workspace_group(workspace)
            .ok_or(Error(409, "Workspace changed."))?;
        access.registry.quorum_routing(&group)?.1.server_ids
    };
    let hint = workspace_quorum::chat_leader_hint(&access, workspace);
    peers.sort_by_key(|peer| Some(peer) != hint.as_ref());
    for peer in peers {
        let current = authorize()?;
        let actor = match &target {
            Some(id) => {
                grant
                    .for_target(id.clone())
                    .filter(Principal::workspace_management)
                    .ok_or_else(denied)?
                    .0
            }
            None => current.0,
        };
        let mut catalog = if peer == access.server_id() {
            if workspace_quorum::writable(&access) != Some(true) {
                continue;
            }
            workspace_quorum::catalog(&access, workspace, operation.clone()).await?
        } else {
            let request = PeerRequest::Catalog {
                actor: Box::new(actor),
                operation: operation.clone(),
            };
            match chat::call(&access, workspace, &peer, request).await {
                Ok(PeerResponse::Catalog { catalog }) => *catalog,
                Ok(PeerResponse::Rejected { status }) => {
                    return Err(match status {
                        403 => denied(),
                        404 => Error(404, "Unknown project."),
                        409 => Error(409, "Project changed. Reopen before editing."),
                        413 => Error(413, "Project exceeds the replication limit."),
                        422 => Error(422, "Invalid project."),
                        _ => Error(503, "Project authority unavailable."),
                    });
                }
                _ => continue,
            }
        };
        authorize()?;
        let runtime = &access.host.runtime;
        let formats = runtime.formats.lock().await;
        let can_manage = |id: &acheflow_media_api::server_workspace::ProjectId| {
            grant
                .for_target(id.clone())
                .is_some_and(|p| p.workspace_management())
        };
        catalog
            .entries
            .retain(|entry| can_manage(&entry.project_id));
        if catalog
            .selected
            .as_ref()
            .is_some_and(|s| !can_manage(&s.project.project_id))
        {
            return Err(denied());
        }
        catalog.preview = formats
            .iter()
            .find_map(preview_info)
            .filter(|p| can_manage(&p.project_id));
        let local = runtime.workspace.read().unwrap();
        catalog.local_revision = runtime.revision_for(&local);
        if catalog.version != 1
            || catalog.workspace_id != *workspace
            || local.as_ref().is_none_or(|w| w.id != *workspace)
        {
            return Err(Error(409, "Workspace changed."));
        }
        catalog.bindings = catalog.selected.as_ref().map_or_else(Vec::new, |edit| {
            project_transfer::layout::catalog_plan(&edit.project, local.as_ref().unwrap())
        });
        return Ok(Json(catalog));
    }
    Err(Error(503, "Workspace quorum leader is unavailable."))
}

fn preview_info(format: &crate::compositor::RunningFormat) -> Option<CatalogPreview> {
    let project = &format.pinned.as_ref()?.workspace;
    let stream = project.stream(format.orientation);
    Some(CatalogPreview {
        name: project.name.clone(),
        orientation: format.orientation,
        base: stream.base.clone(),
        fps: stream.fps,
        project_id: project.project_id.clone(),
        revision: project.edit_revision,
        scene_id: project.active(format.orientation)?,
        run_id: format.run_id.clone(),
    })
}

pub(super) async fn preview(
    State(access): State<Arc<Access>>,
    Extension(grant): Extension<DeviceGrant>,
    Json(request): Json<PreviewRequest>,
) -> Result<Json<CatalogPreview>, Error> {
    let Json(catalog) = handle(
        State(access.clone()),
        Extension(grant.clone()),
        Json(CatalogRequest {
            version: 1,
            workspace_id: request.workspace_id.clone(),
            operation: CatalogOperation::Open {
                project_id: request.project_id.clone(),
            },
        }),
    )
    .await?;
    let selected = catalog
        .selected
        .filter(|s| s.revision == request.revision && s.project.project_id == request.project_id)
        .ok_or(Error(409, "Project changed. Reopen before editing."))?;
    let runtime = &access.host.runtime;
    let _guard = runtime.control.lock().await;
    if !runtime.formats.lock().await.is_empty() {
        return Err(Error(409, "Stop Live before previewing a shared project."));
    }
    let local = runtime
        .saved_state()
        .1
        .filter(|w| w.id == request.workspace_id && w.edit_revision == request.local_revision)
        .ok_or(Error(409, "Local project changed."))?;
    let (mut workspace, bindings) =
        project_transfer::layout::for_preview(&selected.project, &local, &request.bindings)
            .map_err(|message| Error(422, message))?;
    let orientation = workspace
        .scenes
        .iter()
        .find(|scene| scene.id == request.scene_id)
        .ok_or(Error(422, "Unknown scene."))?
        .orientation;
    workspace.set_active(orientation, Some(request.scene_id));
    workspace.edit_revision = selected.revision;
    crate::live::validate(&workspace).map_err(|_| Error(422, "Invalid bound project."))?;
    let mut inputs = std::collections::HashMap::new();
    {
        let active = runtime.inputs.lock().unwrap();
        for (logical, id) in bindings {
            let input = active
                .get(&id)
                .filter(|_| runtime.activated.load(std::sync::atomic::Ordering::Acquire))
                .ok_or(Error(
                    409,
                    "Activate the selected local inputs before starting preview.",
                ))?;
            inputs.insert(logical, input.clone());
        }
    }
    let authorize = || {
        grant
            .for_target(request.project_id.clone())
            .filter(Principal::workspace_management)
            .ok_or_else(denied)?;
        grant
            .current()
            .filter(Principal::workspace_management)
            .ok_or_else(denied)
    };
    authorize()?;
    let capabilities = runtime.capabilities.lock().await.clone();
    jobs::reserve(
        runtime,
        &workspace.target(),
        vec![format!(
            "render/{}",
            orientation.label().to_ascii_lowercase()
        )],
    )
    .await?;
    let pinned = Arc::new(crate::compositor::PinnedProject { workspace, inputs });
    let format = crate::compositor::start_with_source(
        runtime.clone(),
        orientation,
        &capabilities,
        true,
        Some(pinned),
    )
    .await
    .map_err(|_| Error(503, "Cannot start shared preview."))?;
    let result = authorize().and_then(|_| {
        if runtime.saved_state().0 != request.local_revision {
            return Err(Error(409, "Local project changed."));
        }
        preview_info(&format).ok_or(Error(503, "Cannot start shared preview."))
    });
    let info = match result {
        Ok(info) => info,
        Err(error) => {
            format.cancel.cancel();
            format.join().await;
            return Err(error);
        }
    };
    runtime.record_live_format(&format, RunTransition::Started);
    runtime.formats.lock().await.push(format);
    Ok(Json(info))
}

pub(super) async fn stop(
    State(access): State<Arc<Access>>,
    Extension(grant): Extension<DeviceGrant>,
    Json(request): Json<StopPreview>,
) -> Result<Json<()>, Error> {
    let runtime = &access.host.runtime;
    let _guard = runtime.control.lock().await;
    grant
        .current()
        .filter(Principal::workspace_management)
        .ok_or_else(denied)?;
    if !runtime.formats.lock().await.iter().any(|f| {
        f.pinned.is_some() && f.workspace_id == request.workspace_id && f.run_id == request.run_id
    }) {
        return Err(Error(409, "Preview changed."));
    }
    let target = runtime
        .formats
        .lock()
        .await
        .iter()
        .find(|f| f.run_id == request.run_id)
        .map(|f| acheflow_media_api::server_workspace::ProjectTarget {
            workspace_id: f.workspace_id.clone(),
            project_id: f.project_id.clone(),
        })
        .ok_or(Error(409, "Preview changed."))?;
    grant
        .for_target(target.project_id.clone())
        .filter(Principal::workspace_management)
        .ok_or_else(denied)?;
    runtime.stop().await;
    jobs::reserve(runtime, &target, vec![]).await?;
    Ok(Json(()))
}
