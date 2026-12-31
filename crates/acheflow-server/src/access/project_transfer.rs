mod executor_rules;
pub(super) mod layout;
mod store;

use super::{
    server_membership::{bearer, read_limited_reply},
    *,
};
use acheflow_media_api::{
    live::ApiError,
    server_workspace::{
        ApplyProjectCopy, ImportWorkspace, ProjectCopyRequest, ProjectCopySummary, ProjectExport,
        ProjectSourceBindingPlan, ProjectTransfer, ProjectTransferReview, WorkspaceState,
        WorkspaceSummary,
    },
};
use axum::extract::Query;
use std::time::Duration;
use store::{CopyRecord, Snapshot};

pub(super) const EXPORT: &str = "/api/server-membership/project-export";
pub(super) const TRANSFER: &str = "/api/server-membership/project-transfer";
pub(super) const COPIES: &str = "/api/server-membership/project-copies";
pub(super) const RESTORE: &str = "/api/server-membership/project-copies/restore";
pub(super) const APPLY: &str = "/api/server-membership/project-copies/apply";
pub(super) const BINDINGS: &str = "/api/server-membership/project-copies/bindings";
pub(super) const ASSIGNMENTS: &str = "/api/server-membership/command-assignments";
pub(super) const RULES: &str = "/api/server-membership/executor-rules";
const MAX_EXPORT_BYTES: usize = 2 * 1024 * 1024;
type Result<T> = std::result::Result<T, Error>;

pub(super) struct Copies(tokio::sync::Mutex<store::Store>);

impl Copies {
    pub fn new(path: PathBuf) -> Self {
        Self(tokio::sync::Mutex::new(store::Store(path)))
    }
}

pub(super) fn allowed(principal: &Principal) -> bool {
    principal.allows(P::AccessManage) && principal.workspace_management()
}

pub(super) fn routes() -> Router<Arc<Access>> {
    Router::new()
        .route(EXPORT, get(export))
        .route(TRANSFER, get(review).post(save))
        .route(COPIES, get(copies))
        .route(BINDINGS, get(bindings))
        .route(RESTORE, post(restore))
        .route(APPLY, post(apply))
        .route(
            RULES,
            get(executor_rules::get_rules).put(executor_rules::save_rules),
        )
        .route(
            ASSIGNMENTS,
            get(executor_rules::get_assignments).put(executor_rules::save_assignments),
        )
}

fn check(grant: &DeviceGrant) -> Result<()> {
    grant
        .current()
        .filter(allowed)
        .map(|_| ())
        .ok_or_else(denied)
}

fn conflict() -> Error {
    Error(
        409,
        "Project or saved copy changed. Review the transfer again.",
    )
}

fn fingerprint(export: &ProjectExport) -> Result<String> {
    let bytes =
        serde_json::to_vec(export).map_err(|_| Error(503, "Cannot encode shared project."))?;
    Ok(openssl::sha::sha256(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

async fn export(State(access): State<Arc<Access>>, headers: HeaderMap) -> Result<Response> {
    let token = bearer(&headers).ok_or(Error(401, "A server credential is required."))?;
    access.registry.authorize_peer_message(token)?;
    let (revision, workspace) = access.host.runtime.saved_state();
    let workspace = workspace.ok_or(Error(404, "The coordinator has no saved project."))?;
    let export = ProjectExport {
        revision,
        project: layout::export(&workspace),
    };
    let bytes =
        serde_json::to_vec(&export).map_err(|_| Error(503, "Cannot encode shared project."))?;
    if bytes.len() > MAX_EXPORT_BYTES {
        return Err(Error(413, "Shared project exceeds 2 MiB."));
    }
    access.registry.authorize_peer_message(token)?;
    Ok(([(header::CONTENT_TYPE, "application/json")], bytes).into_response())
}

async fn fetch(access: &Access) -> Result<(Snapshot, String)> {
    let upstream = access
        .registry
        .upstream()
        .filter(|upstream| !upstream.revoked)
        .ok_or(Error(
            409,
            "Connect to a coordinator to review its project.",
        ))?;
    let roster = upstream.roster.ok_or(Error(
        409,
        "Connect to a coordinator to review its project.",
    ))?;
    let offline = || Error(502, "Cannot reach the coordinator project export.");
    let reply = access
        .membership_link
        .client
        .get(format!("{}{EXPORT}", upstream.endpoint))
        .bearer_auth(&upstream.token)
        .timeout(Duration::from_secs(5))
        .send()
        .await
        .map_err(|_| offline())?;
    if reply.status() == StatusCode::NOT_FOUND {
        return Err(Error(404, "The coordinator has no saved project."));
    }
    if !reply.status().is_success() {
        return Err(offline());
    }
    let export: ProjectExport = read_limited_reply(reply, MAX_EXPORT_BYTES).await?;
    layout::validate(&export.project).map_err(|_| Error(422, "Invalid shared project layout."))?;
    Ok((
        Snapshot {
            coordinator_id: roster.coordinator_id,
            export,
        },
        upstream.token,
    ))
}

fn expected(
    access: &Access,
    snapshot: &Snapshot,
    token: &str,
    target_revision: u64,
    copy_revision: u64,
) -> Result<ProjectTransfer> {
    if !access.registry.upstream().is_some_and(|upstream| {
        !upstream.revoked
            && upstream.token == token
            && upstream
                .roster
                .is_some_and(|roster| roster.coordinator_id == snapshot.coordinator_id)
    }) {
        return Err(conflict());
    }
    Ok(ProjectTransfer {
        coordinator_id: snapshot.coordinator_id.clone(),
        project_id: snapshot.export.project.project_id.clone(),
        workspace_id: snapshot.export.project.id.clone(),
        source_revision: snapshot.export.revision,
        fingerprint: fingerprint(&snapshot.export)?,
        target_revision,
        copy_revision,
    })
}

async fn review(
    State(access): State<Arc<Access>>,
    Extension(grant): Extension<DeviceGrant>,
) -> Result<Json<ProjectTransferReview>> {
    let (snapshot, token) = fetch(&access).await?;
    let store = access.project_copies.0.lock().await;
    grant
        .for_target(snapshot.export.project.project_id.clone())
        .filter(allowed)
        .ok_or_else(denied)?;
    let (revision, local) = access.host.runtime.saved_state();
    let project = &snapshot.export.project;
    let copy_revision = store
        .load(&project.id, &project.project_id)?
        .map_or(0, |copy| copy.revision);
    Ok(Json(ProjectTransferReview {
        transfer: expected(&access, &snapshot, &token, revision, copy_revision)?,
        project: WorkspaceSummary {
            project_id: project.project_id.clone(),
            id: project.id.clone(),
            name: project.name.clone(),
        },
        scenes: project
            .scenes
            .iter()
            .map(|scene| scene.name.clone())
            .collect(),
        sources: project
            .sources
            .iter()
            .map(|source| source.name.clone())
            .collect(),
        missing_bindings: layout::missing_bindings(project, local.as_ref()),
        executor_rules: project.executor_rules.clone(),
    }))
}

async fn save(
    State(access): State<Arc<Access>>,
    Extension(grant): Extension<DeviceGrant>,
    Json(request): Json<ProjectTransfer>,
) -> Result<Json<ProjectCopySummary>> {
    let (snapshot, token) = fetch(&access).await?;
    let _membership = access.membership_link.operation.lock().await;
    let store = access.project_copies.0.lock().await;
    let runtime = &access.host.runtime;
    let local = runtime.workspace.read().unwrap();
    grant
        .for_target(snapshot.export.project.project_id.clone())
        .filter(allowed)
        .ok_or_else(denied)?;
    let old = store.load(
        &snapshot.export.project.id,
        &snapshot.export.project.project_id,
    )?;
    let copy_revision = old.as_ref().map_or(0, |copy| copy.revision);
    let transfer = expected(
        &access,
        &snapshot,
        &token,
        runtime.revision_for(&local),
        copy_revision,
    )?;
    if transfer != request {
        return Err(conflict());
    }
    if let Some(old) = &old
        && old.current.coordinator_id == snapshot.coordinator_id
        && fingerprint(&old.current.export)? == transfer.fingerprint
    {
        return Ok(Json(old.summary()));
    }
    let revision = copy_revision.checked_add(1).ok_or_else(conflict)?;
    Ok(Json(store.save(&CopyRecord {
        version: 2,
        revision,
        current: snapshot,
        previous: old.map(|copy| copy.current),
    })?))
}

async fn copies(
    State(access): State<Arc<Access>>,
    Extension(grant): Extension<DeviceGrant>,
) -> Result<Json<Vec<ProjectCopySummary>>> {
    let store = access.project_copies.0.lock().await;
    check(&grant)?;
    let mut copies = store.list()?;
    copies.retain(|c| {
        grant
            .for_target(c.project.project_id.clone())
            .is_some_and(|p| allowed(&p))
    });
    Ok(Json(copies))
}

async fn restore(
    State(access): State<Arc<Access>>,
    Extension(grant): Extension<DeviceGrant>,
    Json(request): Json<ProjectCopyRequest>,
) -> Result<Json<ProjectCopySummary>> {
    let store = access.project_copies.0.lock().await;
    let runtime = &access.host.runtime;
    let local = runtime.workspace.read().unwrap();
    grant
        .for_target(request.project_id.clone())
        .filter(allowed)
        .ok_or_else(denied)?;
    let mut copy = store
        .load(&request.workspace_id, &request.project_id)?
        .ok_or_else(conflict)?;
    if copy.revision != request.copy_revision
        || runtime.revision_for(&local) != request.target_revision
    {
        return Err(conflict());
    }
    let previous = copy.previous.take().ok_or_else(conflict)?;
    copy.previous = Some(std::mem::replace(&mut copy.current, previous));
    copy.revision = copy.revision.checked_add(1).ok_or_else(conflict)?;
    store.save(&copy).map(Json)
}

async fn bindings(
    State(access): State<Arc<Access>>,
    Extension(grant): Extension<DeviceGrant>,
    Query(request): Query<ProjectCopyRequest>,
) -> Result<Json<Vec<ProjectSourceBindingPlan>>> {
    let store = access.project_copies.0.lock().await;
    grant
        .for_target(request.project_id.clone())
        .filter(allowed)
        .ok_or_else(denied)?;
    let (revision, local) = access.host.runtime.saved_state();
    let copy = store
        .load(&request.workspace_id, &request.project_id)?
        .ok_or_else(conflict)?;
    if copy.revision != request.copy_revision || revision != request.target_revision {
        return Err(conflict());
    }
    if local.as_ref().is_some_and(|workspace| {
        workspace.id != request.workspace_id || workspace.project_id != request.project_id
    }) {
        return Err(Error(409, "Select this project before applying the copy."));
    }
    Ok(Json(layout::binding_plan(
        &copy.current.export.project,
        local.as_ref(),
    )))
}

async fn apply(
    State(access): State<Arc<Access>>,
    Extension(grant): Extension<DeviceGrant>,
    Json(request): Json<ApplyProjectCopy>,
) -> std::result::Result<Json<WorkspaceState>, (StatusCode, Json<ApiError>)> {
    let map_error = |error: Error| {
        (
            StatusCode::from_u16(error.0).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            Json(ApiError {
                error: error.1.into(),
            }),
        )
    };
    let store = access.project_copies.0.lock().await;
    grant
        .for_target(request.project_id.clone())
        .filter(allowed)
        .ok_or_else(denied)
        .map_err(map_error)?;
    let (revision, local) = access.host.runtime.saved_state();
    let copy = store
        .load(&request.workspace_id, &request.project_id)
        .map_err(map_error)?
        .ok_or_else(|| map_error(conflict()))?;
    if copy.revision != request.copy_revision || revision != request.target_revision {
        return Err(map_error(conflict()));
    }
    let workspace = layout::merge(
        &copy.current.export.project,
        local.as_ref(),
        &request.bindings,
    )
    .map_err(|message| map_error(Error(409, message)))?;
    crate::server_workspace::install_saved_project(
        access.host.clone(),
        grant,
        ImportWorkspace {
            expected_project: local.as_ref().map(|w| w.target()),
            expected_revision: request.target_revision,
            workspace,
        },
    )
    .await
}
