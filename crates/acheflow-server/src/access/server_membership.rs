use super::{
    registry::server_membership::{directory_replica::DirectoryReplica, handoff::{HandoffChallenge, ReadyDirectory, SignedHandoff, TransferCheck}},
    *,
};
mod shared_chat;
use acheflow_media_api::{
    access::Invitation,
    peer_messages::{ActiveWorkspace, MessageSupport, ServerMessageSupport},
    server_membership::{
        ChatCollectorLease, ChatCollectorRequest, ConnectServerRequest, PeerSnapshot,
        ServerConnection, ServerInviteRequest, ServerJoinRequest, ServerJoinResponse, ServerRole,
        DirectoryAttestation, DirectoryHandoffStatus, ServerRoster, SetServerAnchor, SetWorkspaceVoters, TransferDirectory,
        WorkspaceVoters,
    },
};
use axum::extract::DefaultBodyLimit;
use serde::de::DeserializeOwned;
pub(super) use shared_chat::{share_chat, sync_shared_chat};
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use tokio::time::Instant;

const REVOKED_HEADER: &str = "x-acheflow-peer-revoked";
const WORKSPACE_HEADER: &str = "x-acheflow-active-workspace";
pub(super) const QUORUM_PROOF_HEADER: &str = "x-acheflow-quorum-key-proof";
pub(super) const QUORUM_AGREEMENT_HEADER: &str = "x-acheflow-quorum-agreement-proof";
pub(super) const QUORUM_KEYS_HEADER: &str = "x-acheflow-quorum-keys";
const OUTBOUND_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_REPLY: usize = 128 * 1024;
const MAX_DISCOVERY_REPLY: usize = 768 * 1024;
pub(super) const HANDOFF_READY_PATH: &str = "/api/server-membership/directory-ready";
pub(super) const HANDOFF_CHALLENGE_PATH: &str = "/api/server-membership/directory-ready-check";
pub(super) const HANDOFF_PATH: &str = "/api/server-membership/directory-handoff";
const HANDOFF_HEADER: &str = "x-acheflow-directory-handoff";
pub(super) const DIRECTORY_REPLICA_PATH: &str = "/api/server-membership/directory-replica";
const MAX_DIRECTORY_REPLICA_BYTES: usize = 256 * 1024;
pub(super) const DISCOVERY_PATH: &str = "/api/server-membership/peer-discovery";

pub(super) struct Link {
    pub(super) client: reqwest::Client,
    pub(super) operation: tokio::sync::Mutex<()>,
    fresh: AtomicBool,
    chat: shared_chat::LinkChat,
}

impl Link {
    pub(super) fn new() -> Result<Self, String> {
        Ok(Self {
            client: acheflow_client::access::client()?,
            operation: tokio::sync::Mutex::new(()),
            fresh: AtomicBool::new(false),
            chat: Default::default(),
        })
    }
}

pub(super) fn routes() -> Router<Arc<Access>> {
    Router::new()
        .route("/api/server-membership/roster", get(roster))
        .route("/api/server-membership/invitations", post(invite))
        .route("/api/server-membership/join", post(join))
        .route("/api/server-membership/peer-roster", get(peer_roster))
        .route(DISCOVERY_PATH, post(discover))
        .route(DIRECTORY_REPLICA_PATH, get(directory_replica))
        .route(HANDOFF_READY_PATH, post(mark_directory_ready))
        .route(HANDOFF_CHALLENGE_PATH, post(answer_directory_challenge))
        .route(HANDOFF_PATH, post(transfer_directory))
        .route("/api/server-membership/anchors/{id}", put(set_server_anchor))
        .route(
            "/api/server-membership/chat-collector",
            post(chat_collector),
        )
        .route(
            "/api/server-membership/members/{id}",
            delete(revoke).put(set_role),
        )
        .route(
            "/api/server-membership/connection",
            get(connection).post(connect).delete(clear_connection),
        )
        .layer(DefaultBodyLimit::max(4096))
        .merge(
            Router::new()
                .route("/api/server-membership/workspaces/{id}/voters", put(set_workspace_voters))
                .layer(DefaultBodyLimit::max(8192)),
        )
        .merge(shared_chat::routes())
}

async fn roster(
    State(access): State<Arc<Access>>,
    Extension(principal): Extension<Principal>,
) -> Result<Json<ServerRoster>, Error> {
    access.registry.server_roster(&principal.0, now()).map(Json)
}

async fn invite(
    State(access): State<Arc<Access>>,
    Extension(principal): Extension<Principal>,
    Json(request): Json<ServerInviteRequest>,
) -> Result<Json<Invitation>, Error> {
    access
        .registry
        .invite_server(&principal.0, request.role, now())
        .map(Json)
}

async fn join(
    State(access): State<Arc<Access>>,
    headers: HeaderMap,
    Json(request): Json<ServerJoinRequest>,
) -> Result<Json<ServerJoinResponse>, Error> {
    access
        .registry
        .join_server(request, bearer(&headers), now())
        .map(Json)
}

pub(super) fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
}

async fn chat_collector(
    State(access): State<Arc<Access>>,
    headers: HeaderMap,
    Json(request): Json<ChatCollectorRequest>,
) -> Result<Json<ChatCollectorLease>, Error> {
    let token = bearer(&headers).ok_or(Error(401, "A server credential is required."))?;
    access
        .registry
        .claim_chat_collector(Some(token), request)
        .map(Json)
}

pub(super) async fn request_chat_collector(
    access: &Access,
    request: ChatCollectorRequest,
) -> Result<Option<ChatCollectorLease>, Error> {
    let Some(upstream) = access.registry.upstream() else {
        return match access.registry.claim_chat_collector(None, request) {
            Ok(assignment) => Ok(Some(assignment)),
            Err(error) if error.status() == 409 => Ok(None),
            Err(error) => Err(error),
        };
    };
    if upstream.revoked || upstream.roster.is_none() {
        return Ok(None);
    }
    let response = access
        .membership_link
        .client
        .post(format!(
            "{}/api/server-membership/chat-collector",
            upstream.endpoint
        ))
        .timeout(Duration::from_secs(2))
        .header("x-acheflow-request", "1")
        .bearer_auth(&upstream.token)
        .json(&request)
        .send()
        .await
        .map_err(|_| offline())?;
    match response.status() {
        StatusCode::OK => read_reply(response).await.map(Some),
        StatusCode::CONFLICT | StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Ok(None),
        _ => Err(offline()),
    }
}

async fn peer_roster(
    State(access): State<Arc<Access>>,
    headers: HeaderMap,
) -> Result<Response, Error> {
    let token = bearer(&headers).ok_or(Error(401, "A server credential is required."))?;
    if let Some(response) = handoff_response(&access, token)? {
        return Ok(response);
    }
    peer_response(
        access
            .registry
            .peer_roster(token, quorum_version(&headers))
            .map(|(roster, workspace_voters, authority)| PeerSnapshot {
                roster,
                saved_project: Some(access.host.runtime.saved_project()),
                executor_rules: None,
                message_support: Vec::new(),
                workspace_voters,
                directory_authority: Some(authority),
            }),
    )
}

async fn directory_replica(
    State(access): State<Arc<Access>>,
    headers: HeaderMap,
) -> Result<Json<DirectoryReplica>, Error> {
    let token = bearer(&headers).ok_or(Error(401, "A server credential is required."))?;
    access.registry.export_directory_replica(token).map(Json)
}

async fn refresh_directory_replica(access: &Access) -> Result<(), Error> {
    let Some((endpoint, token)) = access.registry.directory_replica_source() else {
        return Ok(());
    };
    let response = access.membership_link.client
        .get(format!("{endpoint}{DIRECTORY_REPLICA_PATH}"))
        .timeout(Duration::from_secs(2))
        .bearer_auth(&token)
        .send().await.map_err(|_| offline())?;
    if !response.status().is_success() {
        return Err(offline());
    }
    let snapshot = read_limited_reply(response, MAX_DIRECTORY_REPLICA_BYTES).await?;
    access.registry.accept_directory_replica(&token, snapshot)
}

async fn discover(
    State(access): State<Arc<Access>>,
    headers: HeaderMap,
    Json(support): Json<MessageSupport>,
) -> Result<Response, Error> {
    let token = bearer(&headers).ok_or(Error(401, "A server credential is required."))?;
    if let Some(response) = handoff_response(&access, token)? {
        return Ok(response);
    }
    let workspace = headers.get(WORKSPACE_HEADER).map(|value| {
        let id = value.to_str().map_err(|_| Error(400, "Invalid workspace announcement."))?;
        Ok(if id.is_empty() {
            ActiveWorkspace::Inactive
        } else {
            ActiveWorkspace::Active {id:id.into()}
        })
    }).transpose()?;
    let quorum_proof = quorum_header(&headers, QUORUM_PROOF_HEADER)?;
    let agreement = quorum_header(&headers, QUORUM_AGREEMENT_HEADER)?;
    peer_response(
        access
            .registry
            .announce_message_support(token, support, workspace, quorum_proof, agreement, quorum_version(&headers))
            .map(|mut directory| {
                let (saved_project, executor_rules) = access.host.runtime.saved_project_and_rules();
                stamp_workspace(&mut directory.message_support, &directory.roster.coordinator_id, &saved_project);
                PeerSnapshot {
                    roster:directory.roster,
                    saved_project: Some(saved_project),
                    executor_rules,
                    message_support:directory.message_support,
                    workspace_voters:directory.workspace_voters,
                    directory_authority:Some(directory.directory_authority),
                }
            }),
    )
}

async fn set_server_anchor(
    State(access): State<Arc<Access>>,
    Extension(principal): Extension<Principal>,
    Path(server_id): Path<String>,
    Json(anchor): Json<SetServerAnchor>,
) -> Result<StatusCode, Error> {
    let url = match &anchor {
        SetServerAnchor::Enabled {url} => Some(url.as_str()),
        SetServerAnchor::Disabled => None,
    };
    access.registry.set_server_anchor(&principal.0, &server_id, url, now())?;
    Ok(StatusCode::NO_CONTENT)
}

async fn set_workspace_voters(
    State(access): State<Arc<Access>>,
    Extension(principal): Extension<Principal>,
    Path(workspace): Path<String>,
    Json(voters): Json<SetWorkspaceVoters>,
) -> Result<Json<WorkspaceVoters>, Error> {
    let local = access.host.runtime.workspace.read().unwrap();
    access.registry.set_workspace_voters(
        &principal.0,
        &workspace,
        local.as_ref().map(|workspace| workspace.id.as_str()),
        voters,
        now(),
    ).map(Json)
}

fn stamp_workspace(
    directory: &mut [ServerMessageSupport],
    server: &str,
    project: &acheflow_media_api::server_workspace::SavedProject,
) {
    if let Some(record) = directory.iter_mut().find(|record| record.server_id == server) {
        record.workspace = Some(match &project.summary {
            Some(summary) => ActiveWorkspace::Active {id:summary.id.clone()},
            None => ActiveWorkspace::Inactive,
        });
    }
}

fn handoff_response(access: &Access, token: &str) -> Result<Option<Response>, Error> {
    match access.registry.handoff_for_peer(token) {
        Ok(Some(transfer)) => Ok(Some((
            StatusCode::CONFLICT,
            [(HANDOFF_HEADER, "1")],
            Json(transfer),
        ).into_response())),
        Ok(None) => Ok(None),
        Err(error) => peer_response(Err(error)).map(Some),
    }
}

async fn mark_directory_ready(
    State(access): State<Arc<Access>>,
    headers: HeaderMap,
    Json(ready): Json<ReadyDirectory>,
) -> Result<StatusCode, Error> {
    let token = bearer(&headers).ok_or(Error(401, "A server credential is required."))?;
    access.registry.record_ready_directory(token, ready)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn answer_directory_challenge(
    State(access): State<Arc<Access>>,
    Json(challenge): Json<HandoffChallenge>,
) -> Result<Json<DirectoryAttestation>, Error> {
    access.registry.answer_directory_challenge(challenge, now()).map(Json)
}

async fn transfer_directory(
    State(access): State<Arc<Access>>,
    Extension(principal): Extension<Principal>,
    Json(request): Json<TransferDirectory>,
) -> Result<Json<DirectoryHandoffStatus>, Error> {
    let (url, challenge) = match access.registry.prepare_directory_transfer(&principal.0, &request, now())? {
        TransferCheck::Committed(status) => return Ok(Json(status)),
        TransferCheck::Candidate {url,challenge} => (url,challenge),
    };
    let response = access.membership_link.client.post(format!("{url}{HANDOFF_CHALLENGE_PATH}"))
        .timeout(Duration::from_secs(3))
        .header("x-acheflow-request", "1")
        .json(&challenge)
        .send().await.map_err(|_| Error(502, "Cannot reach the selected anchor."))?;
    if !response.status().is_success() {
        return Err(Error(409, "The selected anchor did not confirm the directory handoff."));
    }
    let answer = read_limited_reply(response, 4096).await?;
    let _operation = access.membership_link.operation.lock().await;
    access.registry.transfer_directory(&principal.0, request, challenge, answer, now()).map(Json)
}

async fn report_directory_ready(access: &Access) -> Result<(), Error> {
    let Some((endpoint, token, ready)) = access.registry.ready_directory()? else { return Ok(()) };
    let response = access.membership_link.client.post(format!("{endpoint}{HANDOFF_READY_PATH}"))
        .timeout(Duration::from_secs(2))
        .header("x-acheflow-request", "1")
        .bearer_auth(token)
        .json(&ready)
        .send().await.map_err(|_| offline())?;
    if response.status().is_success() { Ok(()) } else { Err(offline()) }
}

async fn process_handoff(access: &Access, token: &str, transfer: SignedHandoff) -> Result<(), Error> {
    access.registry.confirm_directory_handoff(token, &transfer)?;
    if transfer.claims.successor_id == access.server_id() {
        return access.registry.activate_directory_handoff(token, &transfer);
    }
    const MAX_HANDOFF_HOPS: usize = 6;
    let mut chain = vec![transfer];
    for _ in 0..MAX_HANDOFF_HOPS {
        let previous = chain.last().ok_or_else(offline)?;
        let response = access.membership_link.client
            .get(format!("{}/api/server-membership/peer-roster", previous.claims.successor_url))
            .timeout(OUTBOUND_TIMEOUT)
            .header(QUORUM_KEYS_HEADER, "2")
            .bearer_auth(token)
            .send().await.map_err(|_| offline())?;
        if is_handoff(&response) {
            let next: SignedHandoff = read_limited_reply(response, MAX_REPLY).await?;
            previous.verify_next(&next)?;
            chain.push(next);
        } else if response.status().is_success() {
            let snapshot = read_limited_reply(response, MAX_DISCOVERY_REPLY).await?;
            return access.registry.follow_directory_handoff(token, &chain, snapshot);
        } else {
            return Err(offline());
        }
    }
    Err(Error(409, "Too many directory handoffs to reconnect."))
}

fn is_handoff(response: &reqwest::Response) -> bool {
    response.status() == StatusCode::CONFLICT
        && response.headers().get(HANDOFF_HEADER).is_some_and(|value| value == "1")
}

fn quorum_version(headers: &HeaderMap) -> u8 {
    match headers.get(QUORUM_KEYS_HEADER).and_then(|value| value.to_str().ok()) {
        Some("2") => 2,
        Some("1") => 1,
        _ => 0,
    }
}

fn quorum_header<T: DeserializeOwned>(headers: &HeaderMap, name: &'static str) -> Result<Option<T>, Error> {
    headers.get(name).map(|value| {
        let bytes = value.as_bytes();
        if bytes.len() > 768 {
            return Err(Error(400, "Invalid quorum identity header."));
        }
        serde_json::from_slice(bytes).map_err(|_| Error(400, "Invalid quorum identity header."))
    }).transpose()
}

fn peer_response(result: Result<PeerSnapshot, Error>) -> Result<Response, Error> {
    Ok(match result {
        Ok(snapshot) => Json(snapshot).into_response(),
        Err(error) if error.status() == 401 => {
            let mut response = error.into_response();
            response
                .headers_mut()
                .insert(REVOKED_HEADER, header::HeaderValue::from_static("1"));
            response
        }
        Err(error) => return Err(error),
    })
}

fn peer_was_revoked(response: &reqwest::Response) -> bool {
    response.status() == StatusCode::UNAUTHORIZED
        && response
            .headers()
            .get(REVOKED_HEADER)
            .is_some_and(|value| value == "1")
}

async fn revoke(
    State(access): State<Arc<Access>>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<String>,
) -> Result<StatusCode, Error> {
    access.registry.revoke_server(&principal.0, &id, now())?;
    Ok(StatusCode::NO_CONTENT)
}

async fn set_role(
    State(access): State<Arc<Access>>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<String>,
    Json(role): Json<ServerRole>,
) -> Result<StatusCode, Error> {
    access
        .registry
        .set_server_role(&principal.0, &id, role, now())?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) fn coordinator_url(address: &str) -> Result<String, Error> {
    let invalid = || {
        Error(
            400,
            "Use a coordinator HTTPS address or a loopback HTTP address.",
        )
    };
    if address.len() > 512 {
        return Err(invalid());
    }
    let url = url::Url::parse(address.trim()).map_err(|_| invalid())?;
    let loopback = match url.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        _ => false,
    };
    if url.host().is_none()
        || url.port() == Some(0)
        || !(url.scheme() == "https" || url.scheme() == "http" && loopback)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(invalid());
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

async fn connection(
    State(access): State<Arc<Access>>,
    Extension(principal): Extension<Principal>,
) -> Result<Json<ServerConnection>, Error> {
    connection_status(&access, &principal).map(Json)
}

fn connection_status(access: &Access, principal: &Principal) -> Result<ServerConnection, Error> {
    let mut connection = access.registry.server_connection(
        &principal.0,
        now(),
        access.membership_link.fresh.load(Ordering::Acquire),
    )?;
    let project = access.host.runtime.saved_project();
    stamp_workspace(&mut connection.message_support, &principal.0.server_id, &project);
    connection.local_project = Some(project);
    Ok(connection)
}

async fn clear_connection(
    State(access): State<Arc<Access>>,
    Extension(principal): Extension<Principal>,
) -> Result<Json<ServerConnection>, Error> {
    let _operation = access
        .membership_link
        .operation
        .try_lock()
        .map_err(|_| Error(409, "Server connection is being updated."))?;
    let had_upstream = access.registry.upstream().is_some();
    access
        .registry
        .clear_inactive_upstream(&principal.0, now())?;
    if had_upstream {
        access.host.providers.suspend(&access.host).await;
        access.host.providers.reconcile(&access.host).await;
    }
    access.membership_link.fresh.store(false, Ordering::Release);
    connection_status(&access, &principal).map(Json)
}

async fn connect(
    State(access): State<Arc<Access>>,
    Extension(principal): Extension<Principal>,
    Json(request): Json<ConnectServerRequest>,
) -> Result<Json<ServerConnection>, Error> {
    use super::registry::server_membership::validate_join_fields;

    let endpoint = coordinator_url(&request.coordinator_url)?;
    validate_join_fields(&request.code, &request.name)?;
    let link = &access.membership_link;
    let _operation = link
        .operation
        .try_lock()
        .map_err(|_| Error(409, "Server connection is being updated."))?;
    let upstream = access
        .registry
        .prepare_upstream(&principal.0, endpoint, now())?;
    // Drop local subscriptions before joining the other coordinator.
    access.host.providers.suspend(&access.host).await;
    access.host.providers.reconcile(&access.host).await;
    let response = link
        .client
        .post(format!("{}/api/server-membership/join", upstream.endpoint))
        .timeout(OUTBOUND_TIMEOUT)
        .header("x-acheflow-request", "1")
        .bearer_auth(&upstream.token)
        .json(&ServerJoinRequest {
            server_id: access.server_id(),
            code: request.code,
            name: request.name,
        })
        .send()
        .await
        .map_err(|_| offline())?;
    if !response.status().is_success() {
        return Err(match response.status() {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                Error(403, "Coordinator rejected the server invitation.")
            }
            StatusCode::CONFLICT => Error(409, "Coordinator could not register this server."),
            _ => offline(),
        });
    }
    let joined: ServerJoinResponse = read_reply(response).await?;
    if joined.token != upstream.token {
        return Err(Error(
            502,
            "Coordinator returned an invalid server credential.",
        ));
    }
    access.registry.accept_upstream_roster(joined.roster)?;
    link.fresh.store(true, Ordering::Release);
    connection_status(&access, &principal).map(Json)
}

fn offline() -> Error {
    Error(502, "Cannot reach the coordinator.")
}

async fn read_reply<T: DeserializeOwned>(response: reqwest::Response) -> Result<T, Error> {
    read_limited_reply(response, MAX_REPLY).await
}

pub(super) async fn read_limited_reply<T: DeserializeOwned>(
    mut response: reqwest::Response,
    max_len: usize,
) -> Result<T, Error> {
    let mut body = Vec::new();
    let invalid = || Error(502, "Coordinator returned an invalid response.");
    while let Some(chunk) = response.chunk().await.map_err(|_| offline())? {
        if body.len() + chunk.len() > max_len {
            return Err(invalid());
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|_| invalid())
}

pub(super) async fn refresh(access: &Access) {
    let link = &access.membership_link;
    let Ok(operation) = link.operation.try_lock() else {
        return;
    };
    let Some(upstream) = access
        .registry
        .upstream()
        .filter(|upstream| !upstream.revoked)
    else {
        return;
    };
    let live = async {
        let started = Instant::now();
        let project = access.host.runtime.saved_project();
        let workspace = project.summary.as_ref().map_or("", |summary| summary.id.as_str());
        let mut discovery = link
            .client
            .post(format!("{}{DISCOVERY_PATH}", upstream.endpoint))
            .timeout(OUTBOUND_TIMEOUT)
            .header("x-acheflow-request", "1")
            .header(WORKSPACE_HEADER, workspace)
            .header(QUORUM_KEYS_HEADER, "2")
            .bearer_auth(&upstream.token)
            .json(&super::peer_messages::support());
        if let Some(proof) = access.registry.quorum_registration(&upstream.token)? {
            let serialized = serde_json::to_string(&proof).map_err(|_| offline())?;
            discovery = discovery.header(QUORUM_PROOF_HEADER, serialized);
        }
        if let Some(agreement) = access.registry.quorum_agreement(&upstream.token)? {
            let serialized = serde_json::to_string(&agreement).map_err(|_| offline())?;
            discovery = discovery.header(QUORUM_AGREEMENT_HEADER, serialized);
        }
        let response = discovery
            .send()
            .await
            .map_err(|_| offline())?;
        let response = if !peer_was_revoked(&response)
            && matches!(
                response.status(),
                StatusCode::UNAUTHORIZED | StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED
            ) {
            link.client
                .get(format!(
                    "{}/api/server-membership/peer-roster",
                    upstream.endpoint
                ))
                .timeout(OUTBOUND_TIMEOUT)
                .header(QUORUM_KEYS_HEADER, "2")
                .bearer_auth(&upstream.token)
                .send()
                .await
                .map_err(|_| offline())?
        } else {
            response
        };
        if is_handoff(&response) {
            let transfer = read_limited_reply(response, MAX_REPLY).await?;
            process_handoff(access, &upstream.token, transfer).await?;
            return Ok(Some(None));
        }
        if peer_was_revoked(&response) {
            access.registry.mark_upstream_revoked()?;
            return Ok(None);
        }
        if !response.status().is_success() {
            return Ok(None);
        }
        let rules = access.registry.accept_upstream_snapshot(
            read_limited_reply(response, MAX_DISCOVERY_REPLY).await?,
            started,
        )?;
        Ok::<_, Error>(Some(rules))
    }
    .await;
    link.fresh
        .store(matches!(live, Ok(Some(_))), Ordering::Release);
    if matches!(live, Ok(Some(_))) {
        let _ = refresh_directory_replica(access).await;
        let _ = report_directory_ready(access).await;
    }
    if let Ok(Some(Some(rules))) = live {
        let host = &access.host;
        if !host
            .runtime
            .workspace
            .read()
            .unwrap()
            .as_ref()
            .is_some_and(|workspace| {
                workspace.id == rules.workspace_id && workspace.executor_rules != rules.rules
            })
        {
            return;
        }
        let _command = host.command_lock.lock().await;
        let applied = {
            let _control = host.runtime.control.lock().await;
            apply_executor_rules(&host.runtime, rules)
        };
        drop(operation);
        match applied {
            Ok(true) => {
                host.snapshot(0, 0);
                host.providers.reconcile(host).await;
            }
            Ok(false) => {}
            Err(error) => eprintln!("Shared executor rules: {error}"),
        }
    }
}

fn apply_executor_rules(
    runtime: &crate::live::Runtime,
    rules: acheflow_media_api::server_workspace::SavedExecutorRules,
) -> Result<bool, String> {
    let revision = {
        let saved = runtime.workspace.read().unwrap();
        if !saved.as_ref().is_some_and(|workspace| {
            workspace.id == rules.workspace_id && workspace.executor_rules != rules.rules
        }) {
            return Ok(false);
        }
        runtime.revision_for(&saved)
    };
    runtime.update_workspace_checked(&rules.workspace_id, Some(revision), |workspace| {
        workspace.executor_rules = rules.rules;
        Ok(())
    })?;
    Ok(true)
}

pub(super) async fn sync(access: Arc<Access>, shutdown: crate::Shutdown) {
    let mut ticks = tokio::time::interval(Duration::from_secs(5));
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = shutdown.cancelled() => return,
            _ = ticks.tick() => refresh(&access).await,
            _ = access.host.runtime.workspace_changed.notified() => refresh(&access).await,
        }
    }
}
