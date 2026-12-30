use super::{
    registry::project_events::{normalize_input, validate_input},
    server_membership::{bearer, read_limited_reply},
    *,
};
use acheflow_media_api::{
    peer_messages::{PROTOCOL_VERSION, PeerBatch, PeerMessage, PeerReceipt},
    project_events::{
        EventBatch, EventInput, EventKind, EventPage, EventQuery, ModerationWorkspace,
        ProjectEvent, TeamChatMessage, TeamChatSend,
    },
};
use axum::extract::{DefaultBodyLimit, Query};
use std::time::Duration;

pub(super) const PEER_PATH: &str = "/api/server-membership/project-events";
pub(super) const ARCHIVE_PATH: &str = "/api/project-events/coordinator-history";
const WIRE_BYTES: usize = 2 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(3);

pub(super) fn routes() -> Router<Arc<Access>> {
    Router::new()
        .route("/api/moderation/workspaces", get(moderation_workspaces))
        .route("/api/project-events", get(device_page))
        .route("/api/project-team-chat/history", get(coordinator_team_page))
        .route(ARCHIVE_PATH, get(coordinator_event_page))
        .route(
            "/api/project-team-chat",
            post(send_team_chat).layer(DefaultBodyLimit::max(16 * 1024)),
        )
        .route(PEER_PATH, get(peer_page).post(peer_append))
        .layer(DefaultBodyLimit::max(WIRE_BYTES))
}

async fn moderation_workspaces(
    State(access): State<Arc<Access>>,
    Extension(grant): Extension<DeviceGrant>,
) -> Result<Json<Vec<ModerationWorkspace>>, Error> {
    let actor = grant.current().ok_or_else(denied)?;
    access
        .registry
        .moderation_workspaces(&actor.0, now())
        .map(Json)
}

fn unavailable() -> Error {
    Error(503, "Project event journal is unavailable.")
}

fn active_workspace(access: &Access) -> Option<String> {
    access
        .host
        .runtime
        .workspace
        .read()
        .unwrap()
        .as_ref()
        .map(|workspace| workspace.id.clone())
}

fn workspace_matches(access: &Access, id: &str) -> Result<(), Error> {
    if active_workspace(access).as_deref() != Some(id) {
        return Err(Error(409, "Project is not active on this server."));
    }
    Ok(())
}

fn page(access: &Access, token: Option<&str>, query: EventQuery) -> Result<EventPage, Error> {
    let workspace = access.host.runtime.workspace.read().unwrap();
    access
        .registry
        .project_events(token, workspace.as_ref(), query)
}

async fn load(
    access: Arc<Access>,
    token: Option<String>,
    query: EventQuery,
) -> Result<EventPage, Error> {
    tokio::task::spawn_blocking(move || page(&access, token.as_deref(), query))
        .await
        .map_err(|_| unavailable())?
}

async fn device_page(
    State(access): State<Arc<Access>>,
    Extension(grant): Extension<DeviceGrant>,
    Query(query): Query<EventQuery>,
) -> Result<Json<EventPage>, Error> {
    read_device_page(access, grant, query, false)
        .await
        .map(Json)
}

async fn coordinator_team_page(
    State(access): State<Arc<Access>>,
    Extension(grant): Extension<DeviceGrant>,
    Query(mut query): Query<EventQuery>,
) -> Result<Json<EventPage>, Error> {
    query.kind = Some(EventKind::TeamChat);
    read_device_page(access, grant, query, true).await.map(Json)
}

async fn coordinator_event_page(
    State(access): State<Arc<Access>>,
    Extension(grant): Extension<DeviceGrant>,
    Query(query): Query<EventQuery>,
) -> Result<Json<EventPage>, Error> {
    if query.kind == Some(EventKind::TeamChat) {
        return Err(denied());
    }
    read_device_page(access, grant, query, true).await.map(Json)
}

async fn read_device_page(
    access: Arc<Access>,
    grant: DeviceGrant,
    query: EventQuery,
    coordinator_only: bool,
) -> Result<EventPage, Error> {
    let allowed = |principal: Principal| match query.kind {
        Some(EventKind::TeamChat) => principal.allows(P::TeamChatRead),
        _ => principal.any(&[P::InteractiveView, P::InteractiveManage]),
    };
    if !grant.current().is_some_and(allowed) {
        return Err(denied());
    }
    if !access
        .host
        .runtime
        .workspace
        .read()
        .unwrap()
        .as_ref()
        .is_some_and(|active| query.matches(active))
    {
        return Err(Error(409, "Project is not active on this server."));
    }
    let result: EventPage =
        if !coordinator_only && super::anchor_transport::journal::enabled(&access) {
            let coordinator_history = access.registry.upstream().is_some_and(|upstream| {
                access
                    .registry
                    .coordinator_matches_workspace(&upstream.token, &query.workspace_id)
            });
            let owner = access.clone();
            let query = query.clone();
            tokio::task::spawn_blocking(move || {
                let workspace = owner.host.runtime.workspace.read().unwrap();
                if !workspace
                    .as_ref()
                    .is_some_and(|workspace| query.matches(workspace))
                {
                    return Err(Error(409, "Project is not active on this server."));
                }
                let team_chat = query.kind == Some(EventKind::TeamChat);
                let mut page = owner.registry.local_project_events(query)?;
                if team_chat {
                    page.coordinator_team_history = coordinator_history;
                } else {
                    page.coordinator_event_history = coordinator_history;
                }
                Ok(page)
            })
            .await
            .map_err(|_| unavailable())??
        } else {
            match access.registry.upstream() {
                Some(upstream)
                    if access
                        .registry
                        .coordinator_matches_workspace(&upstream.token, &query.workspace_id) =>
                {
                    let response = access
                        .membership_link
                        .client
                        .get(format!("{}{PEER_PATH}", upstream.endpoint))
                        .timeout(TIMEOUT)
                        .bearer_auth(&upstream.token)
                        .query(&query)
                        .send()
                        .await
                        .map_err(|_| unavailable())?;
                    if !response.status().is_success()
                        || !access.registry.upstream().is_some_and(|current| {
                            !current.revoked && current.token == upstream.token
                        })
                    {
                        return Err(unavailable());
                    }
                    read_limited_reply(response, WIRE_BYTES).await?
                }
                Some(_) => return Err(unavailable()),
                None => load(access.clone(), None, query.clone()).await?,
            }
        };
    if !access
        .host
        .runtime
        .workspace
        .read()
        .unwrap()
        .as_ref()
        .is_some_and(|active| query.matches(active))
    {
        return Err(Error(409, "Project is not active on this server."));
    }
    if !grant.current().is_some_and(allowed) {
        return Err(denied());
    }
    if result.records.iter().any(|row| !query.accepts(&row.input)) {
        return Err(unavailable());
    }
    Ok(result)
}

async fn send_team_chat(
    State(access): State<Arc<Access>>,
    Extension(grant): Extension<DeviceGrant>,
    Json(request): Json<TeamChatSend>,
) -> Result<(StatusCode, Json<()>), Error> {
    workspace_matches(&access, &request.workspace_id)?;
    let actor = grant
        .current()
        .filter(|actor| actor.allows(P::TeamChatSend))
        .ok_or_else(denied)?;
    let id = request.id;
    let input = EventInput {
        project_id: None,
        source: "team".into(),
        occurred_at_ms: now(),
        event: ProjectEvent::TeamChat {
            message: TeamChatMessage {
                id: id.clone(),
                user_id: actor.0.user.id,
                author: actor.0.user.name,
                text: request.text.trim().into(),
            },
        },
    };
    validate_input(&input)?;
    if super::anchor_transport::journal::enabled(&access) {
        super::anchor_transport::journal::queue(access, request.workspace_id, input).await?;
        return Ok((StatusCode::ACCEPTED, Json(())));
    }
    let unavailable = || Error(503, "Team chat delivery is unavailable. Try again.");
    match access.registry.upstream() {
        None => {
            append(
                access,
                None,
                EventBatch {
                    workspace_id: request.workspace_id,
                    events: vec![input],
                },
            )
            .await?
        }
        Some(upstream)
            if access
                .registry
                .coordinator_matches_workspace(&upstream.token, &request.workspace_id) =>
        {
            let response = access
                .membership_link
                .client
                .post(format!(
                    "{}{}",
                    upstream.endpoint,
                    super::peer_messages::PATH
                ))
                .bearer_auth(&upstream.token)
                .header("x-acheflow-request", "1")
                .timeout(TIMEOUT)
                .json(&PeerBatch {
                    version: PROTOCOL_VERSION,
                    workspace_id: request.workspace_id,
                    messages: vec![PeerMessage::project(id, &input).map_err(|_| unavailable())?],
                })
                .send()
                .await
                .map_err(|_| unavailable())?;
            if response.status() == StatusCode::CONFLICT {
                return Err(Error(409, "Project is not active on the coordinator."));
            }
            if !response.status().is_success() {
                return Err(unavailable());
            }
            let receipt: PeerReceipt = read_limited_reply(response, 4096).await?;
            if receipt.unsupported > 0 {
                return Err(Error(422, "The coordinator does not support team chat."));
            }
            if receipt.accepted != 1 || receipt.rejected != 0 {
                return Err(unavailable());
            }
        }
        Some(_) => return Err(unavailable()),
    }
    Ok((StatusCode::OK, Json(())))
}

async fn peer_page(
    State(access): State<Arc<Access>>,
    headers: HeaderMap,
    Query(query): Query<EventQuery>,
) -> Result<Json<EventPage>, Error> {
    let token = bearer(&headers).ok_or(Error(401, "A server credential is required."))?;
    load(access, Some(token.into()), query).await.map(Json)
}

async fn append(
    access: Arc<Access>,
    token: Option<String>,
    batch: EventBatch,
) -> Result<(), Error> {
    tokio::task::spawn_blocking(move || {
        let workspace = access.host.runtime.workspace.read().unwrap();
        access
            .registry
            .append_project_events(token.as_deref(), workspace.as_ref(), batch)
    })
    .await
    .map_err(|_| unavailable())?
}

async fn peer_append(
    State(access): State<Arc<Access>>,
    headers: HeaderMap,
    Json(batch): Json<EventBatch>,
) -> Result<StatusCode, Error> {
    let token = bearer(&headers).ok_or(Error(401, "A server credential is required."))?;
    append(access, Some(token.into()), batch).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) fn requires_explicit_topic(event: &ProjectEvent) -> bool {
    matches!(
        event,
        ProjectEvent::InteractionRequested { .. }
            | ProjectEvent::DonationCorrection { .. }
            | ProjectEvent::ClientExecution { .. }
            | ProjectEvent::LiveFormat { .. }
            | ProjectEvent::RelayRoute { .. }
    )
}

pub(super) fn queue(access: &Access, workspace: &str, mut input: EventInput) -> Result<(), Error> {
    if input.event.kind() == EventKind::TeamChat {
        return Err(denied());
    }
    validate_input(&input)?;
    normalize_input(&mut input);
    access.registry.stage_project_event(workspace, input)
}

pub(super) async fn flush(access: &Arc<Access>) {
    let Some(target) = access
        .host
        .runtime
        .workspace
        .read()
        .unwrap()
        .as_ref()
        .map(|w| w.target())
    else {
        return;
    };
    let workspace = target.workspace_id.clone();
    let Some(roster) = access.registry.anchor_roster() else {
        return;
    };
    let network = roster.network_id().to_owned();
    let pending = {
        let access = access.clone();
        let workspace = workspace.clone();
        let network = network.clone();
        let project_id = target.project_id.clone();
        tokio::task::spawn_blocking(move || {
            access
                .registry
                .staged_project_events(&workspace, &project_id, &network)
        })
        .await
    };
    let Ok(Ok(pending)) = pending else { return };
    if pending.is_empty()
        || !access
            .host
            .runtime
            .workspace
            .read()
            .unwrap()
            .as_ref()
            .is_some_and(|active| target.matches(active))
    {
        return;
    }
    let (tickets, events): (Vec<_>, Vec<_>) = pending
        .into_iter()
        .map(|entry| (entry.ticket, entry.input))
        .unzip();
    let batch = EventBatch {
        workspace_id: workspace.clone(),
        events,
    };
    let delivered = if !roster.anchors.is_empty() {
        super::anchor_transport::journal::queue_observations(
            access.clone(),
            network,
            batch.workspace_id,
            tickets.iter().cloned().zip(batch.events).collect(),
        )
        .await
        .is_ok()
    } else {
        match access.registry.upstream() {
            Some(upstream)
                if !upstream.revoked
                    && upstream.roster.as_ref().is_some_and(|current| {
                        current.network_id() == network
                            && current.coordinator_id == roster.coordinator_id
                    }) =>
            {
                let Ok(messages) = tickets
                    .iter()
                    .cloned()
                    .zip(&batch.events)
                    .map(|(ticket, event)| PeerMessage::project(ticket, event))
                    .collect::<Result<Vec<_>, _>>()
                else {
                    return;
                };
                let envelope = PeerBatch {
                    version: PROTOCOL_VERSION,
                    workspace_id: batch.workspace_id.clone(),
                    messages,
                };
                let legacy = EventBatch {
                    workspace_id: batch.workspace_id.clone(),
                    events: batch
                        .events
                        .into_iter()
                        .filter(|input| {
                            !requires_explicit_topic(&input.event)
                                && !matches!(
                                    input.event,
                                    ProjectEvent::Poll { .. } | ProjectEvent::TeamChat { .. }
                                )
                        })
                        .collect(),
                };
                super::peer_messages::send(
                    access,
                    &upstream.endpoint,
                    &upstream.token,
                    &envelope,
                    PEER_PATH,
                    (!legacy.events.is_empty()).then_some(&legacy),
                )
                .await
                .is_some_and(|(_, acknowledged)| acknowledged)
            }
            None if roster.coordinator_id == access.server_id() => {
                append(access.clone(), None, batch).await.is_ok()
            }
            _ => false,
        }
    };
    if delivered {
        let access = access.clone();
        let result = tokio::task::spawn_blocking(move || {
            access
                .registry
                .finish_staged_project_events(&workspace, &target.project_id, &tickets)
        })
        .await;
        if !matches!(result, Ok(Ok(()))) {
            eprintln!("Could not acknowledge staged project observations.");
        }
    }
}

pub(super) async fn sync(access: Arc<Access>, shutdown: crate::Shutdown) {
    let mut ticker = tokio::time::interval(Duration::from_millis(250));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = shutdown.cancelled() => return,
            _ = ticker.tick() => {}
        }
        tokio::select! {
            _ = shutdown.cancelled() => return,
            _ = flush(&access) => {}
        }
    }
}
