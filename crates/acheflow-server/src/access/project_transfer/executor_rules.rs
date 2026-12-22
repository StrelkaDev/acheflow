use super::*;
use crate::access::workspace_quorum::{self, Assignments};
use acheflow_media_api::server_workspace::SavedExecutorRules;

pub(super) async fn get_rules(
    State(access): State<Arc<Access>>,
    Extension(grant): Extension<DeviceGrant>,
) -> Result<Json<SavedExecutorRules>> {
    check(&grant)?;
    let (revision, workspace) = access.host.runtime.saved_state();
    let workspace = workspace.ok_or(Error(404, "This server has no saved project."))?;
    if access.registry.workspace_group(&workspace.id).is_some() {
        return workspace_quorum::rules(&access, &workspace.id)
            .await
            .map(Json);
    }
    Ok(Json(SavedExecutorRules {
        workspace_id: workspace.id,
        project_id: workspace.project_id,
        revision,
        rules: workspace.executor_rules,
    }))
}

pub(super) async fn save_rules(
    State(access): State<Arc<Access>>,
    Extension(grant): Extension<DeviceGrant>,
    Json(mut request): Json<SavedExecutorRules>,
) -> Result<Json<SavedExecutorRules>> {
    request
        .rules
        .validate()
        .map_err(|_| Error(422, "Invalid or duplicate shared account and channel rule."))?;
    check(&grant)?;
    let configured = access
        .host
        .runtime
        .workspace
        .read()
        .unwrap()
        .as_ref()
        .is_some_and(|workspace| access.registry.workspace_group(&workspace.id).is_some());
    if configured {
        return workspace_quorum::save_rules(&access, request)
            .await
            .map(Json);
    }
    let _command = access.host.command_lock.lock().await;
    let membership = access
        .membership_link
        .operation
        .try_lock()
        .map_err(|_| Error(409, "Server connection is being updated."))?;
    access.registry.require_directory_coordinator()?;
    {
        let _control = access.host.runtime.control.lock().await;
        check(&grant)?;
        let (revision, workspace) = access.host.runtime.saved_state();
        let workspace = workspace
            .filter(|workspace| {
                workspace.id == request.workspace_id
                    && request.project_id == workspace.project_id
                    && revision == request.revision
            })
            .ok_or_else(conflict)?;
        if access.registry.workspace_group(&workspace.id).is_some() {
            return Err(conflict());
        }
        if workspace.executor_rules == request.rules {
            return Ok(Json(request));
        }
        request.revision = access
            .host
            .runtime
            .update_workspace_checked(&request.workspace_id, Some(request.revision), |workspace| {
                workspace.executor_rules = request.rules.clone();
                Ok(())
            })
            .map_err(|message| {
                if message.starts_with("conflict:") {
                    conflict()
                } else {
                    Error(503, "Cannot save shared executor rules.")
                }
            })?;
    }
    drop(membership);
    access.host.snapshot(0, 0);
    access.host.providers.reconcile(&access.host).await;
    Ok(Json(request))
}

pub(super) async fn get_assignments(
    State(access): State<Arc<Access>>,
    Extension(grant): Extension<DeviceGrant>,
) -> Result<Json<Assignments>> {
    check(&grant)?;
    let workspace = access
        .host
        .runtime
        .workspace
        .read()
        .unwrap()
        .as_ref()
        .map(|workspace| workspace.id.clone())
        .ok_or(Error(404, "This server has no saved project."))?;
    workspace_quorum::assignments(&access, &workspace)
        .await
        .map(Json)
}

pub(super) async fn save_assignments(
    State(access): State<Arc<Access>>,
    Extension(grant): Extension<DeviceGrant>,
    Json(request): Json<Assignments>,
) -> Result<Json<Assignments>> {
    check(&grant)?;
    workspace_quorum::save_assignments(&access, request)
        .await
        .map(Json)
}
