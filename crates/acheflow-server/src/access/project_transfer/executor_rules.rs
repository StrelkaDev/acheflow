use super::*;
use acheflow_media_api::server_workspace::SavedExecutorRules;

pub(super) async fn get_rules(
    State(access): State<Arc<Access>>,
    Extension(grant): Extension<DeviceGrant>,
) -> Result<Json<SavedExecutorRules>> {
    check(&grant)?;
    let (revision, workspace) = access.host.runtime.saved_state();
    let workspace = workspace.ok_or(Error(404, "This server has no saved project."))?;
    Ok(Json(SavedExecutorRules {
        workspace_id: workspace.id,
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
                workspace.id == request.workspace_id && revision == request.revision
            })
            .ok_or_else(conflict)?;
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
