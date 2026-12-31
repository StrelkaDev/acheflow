//! Saved project API; connecting a client does not import or activate a project.
use crate::{access::Principal, control::ControlHost};
use acheflow_media_api::{
    live::ApiError,
    server_workspace::{ImportWorkspace, WorkspaceState, WorkspaceSummary},
};
use axum::{
    Extension, Json, Router,
    extract::{Query, State},
    http::StatusCode,
    routing::{get, post},
};
use std::sync::Arc;

pub(crate) fn routes(host: Arc<ControlHost>) -> Router {
    let routes = Router::new().route("/api/workspace", get(snapshot));
    if host.infrastructure_only {
        return routes.with_state(host);
    }
    routes
        .route("/api/workspace", axum::routing::delete(remove_saved))
        .route("/api/workspace/import", post(import))
        .with_state(host)
}
fn view(host: &ControlHost, principal: &Principal) -> WorkspaceState {
    let (revision, workspace) = host.runtime.saved_state();
    let summary = workspace.as_ref().map(|w| WorkspaceSummary {
        project_id: w.project_id.clone(),
        id: w.id.clone(),
        name: w.name.clone(),
    });
    let editable = principal.workspace_management();
    let view = if editable {
        None
    } else {
        workspace.clone().map(|w| display(w, principal))
    };
    WorkspaceState {
        infrastructure_only: host.infrastructure_only,
        server_id: principal.0.server_id.clone(),
        revision,
        summary,
        view,
        workspace: if editable { workspace } else { None },
    }
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    workspace_id: Option<String>,
    project_id: Option<acheflow_media_api::server_workspace::ProjectId>,
}

async fn snapshot(
    State(host): State<Arc<ControlHost>>,
    Extension(principal): Extension<Principal>,
    Query(selection): Query<Selection>,
) -> Result<Json<WorkspaceState>, Error> {
    let state = view(&host, &principal);
    if selection.workspace_id.is_some() || selection.project_id.is_some() {
        let matches = state.summary.as_ref().is_some_and(|summary| {
            selection.workspace_id.as_ref() == Some(&summary.id)
                && selection.project_id.as_ref() == Some(&summary.project_id)
        });
        if !matches {
            return Err(error(
                "conflict: Selected project is no longer active.".into(),
            ));
        }
    }
    Ok(Json(state))
}
type Error = (StatusCode, Json<ApiError>);
fn error(error: String) -> Error {
    let status = if error.starts_with("conflict:") {
        StatusCode::CONFLICT
    } else if error.contains("save workspace") {
        StatusCode::SERVICE_UNAVAILABLE
    } else {
        StatusCode::UNPROCESSABLE_ENTITY
    };
    (status, Json(ApiError { error }))
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct DeleteSaved {
    expected_project: acheflow_media_api::server_workspace::ProjectTarget,
    expected_revision: u64,
    server_id: String,
}

async fn remove_saved(
    State(host): State<Arc<ControlHost>>,
    Extension(grant): Extension<crate::access::DeviceGrant>,
    Json(request): Json<DeleteSaved>,
) -> Result<Json<WorkspaceState>, Error> {
    let _command = host.command_lock.lock().await;
    if !host.guests.lock().await.is_empty() || host.providers.active().await {
        return Err(error(
            "conflict: Deactivate extensions before deleting.".into(),
        ));
    }
    let _control = host.runtime.control.lock().await;
    let principal = grant
        .current()
        .filter(Principal::workspace_management)
        .ok_or_else(|| {
            (
                StatusCode::FORBIDDEN,
                Json(ApiError {
                    error: "This device does not have permission.".into(),
                }),
            )
        })?;
    if principal.0.server_id != request.server_id {
        return Err(error(
            "conflict: Saved project changed. Refresh before deleting.".into(),
        ));
    }
    host.runtime
        .delete_saved(&request.expected_project, request.expected_revision)
        .await
        .map_err(error)?;
    host.client_execution.lock().unwrap().withdraw_workspace(
        &request.expected_project.workspace_id,
        crate::control::now_ms(),
    );
    Ok(Json(view(&host, &principal)))
}

async fn import(
    State(host): State<Arc<ControlHost>>,
    Extension(grant): Extension<crate::access::DeviceGrant>,
    Json(request): Json<ImportWorkspace>,
) -> Result<Json<WorkspaceState>, Error> {
    install_saved_project(host, grant, request).await
}

pub(crate) async fn install_saved_project(
    host: Arc<ControlHost>,
    grant: crate::access::DeviceGrant,
    mut request: ImportWorkspace,
) -> Result<Json<WorkspaceState>, Error> {
    let _command = host.command_lock.lock().await;
    if !host.guests.lock().await.is_empty() || host.providers.active().await {
        return Err(error(
            "conflict: Deactivate extensions before importing a workspace.".into(),
        ));
    }
    crate::workspace_extensions::validate_public_settings(&host, &request.workspace)
        .and_then(|_| crate::dependencies::pin(&host, &mut request.workspace))
        .map_err(error)?;
    request.workspace.edit_revision = request.expected_revision;
    let _control = host.runtime.control.lock().await;
    let previous = host
        .runtime
        .workspace
        .read()
        .unwrap()
        .as_ref()
        .map(|w| w.target());
    if request.expected_project != previous {
        return Err(error(
            "conflict: Active project changed. Refresh before importing.".into(),
        ));
    }
    if previous.as_ref() != Some(&request.workspace.target()) && host.runtime.relay.active().await {
        return Err(error(
            "conflict: Stop Relay before importing a workspace.".into(),
        ));
    }
    let principal = grant
        .for_target(request.workspace.project_id.clone())
        .filter(Principal::workspace_management)
        .ok_or_else(|| {
            (
                StatusCode::FORBIDDEN,
                Json(ApiError {
                    error: "This device does not have permission.".into(),
                }),
            )
        })?;
    host.runtime
        .install(request.workspace, false)
        .await
        .map_err(error)?;
    if let Some(previous) = previous {
        host.client_execution
            .lock()
            .unwrap()
            .withdraw_workspace(&previous.workspace_id, crate::control::now_ms());
    }
    Ok(Json(view(&host, &principal)))
}

pub(crate) fn display(
    mut workspace: acheflow_media_api::workspace::Workspace,
    principal: &Principal,
) -> acheflow_media_api::workspace::Workspace {
    use acheflow_media_api::access::Permission as P;
    workspace.project.settings = serde_json::json!({});
    workspace.project.data = serde_json::json!({});
    workspace.server_url.clear();
    workspace.client_extensions.clear();
    workspace.extensions.clear();
    workspace.client_capabilities.clear();
    workspace.executor_rules = Default::default();
    workspace.server_integrations.clear();
    for source in &mut workspace.sources {
        source.url.clear();
        source.key.clear();
    }
    for stream in [&mut workspace.horizontal, &mut workspace.vertical] {
        for output in &mut stream.outputs {
            output.url.clear();
            output.key.clear();
        }
    }
    if !principal.any(&[P::StudioView, P::ScenesManage]) {
        workspace.sources.clear();
        workspace.scenes.clear();
        workspace.horizontal.outputs.clear();
        workspace.vertical.outputs.clear();
        workspace.horizontal_scene = None;
        workspace.vertical_scene = None;
    }
    workspace
}
