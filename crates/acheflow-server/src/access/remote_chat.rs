use super::{
    anchor_transport::chat::{self, Request as AnchorRequest, Response as AnchorResponse},
    server_membership::{bearer, read_limited_reply},
    *,
};
use acheflow_extension_api::{
    client_execution::{Capability, InstructionState},
    integration::{valid_id, valid_provider_id},
};
use acheflow_media_api::server_workspace::ProjectId;
use acheflow_media_api::{
    control::{ChatSender, ControlAction},
    remote_chat::{
        AssignedSend, Exchange, ExchangePage, InteractionExecutor, InteractionRequest,
        InteractionTarget, Report, SendOutcome, SendRequest, SendResult, VERSION, WorkspaceCommand,
    },
};
use axum::extract::DefaultBodyLimit;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Mutex,
    time::Duration,
};
use tokio::time::Instant;

pub(super) mod broker;
mod confirmation;
mod store;
pub(super) const PATH: &str = "/api/server-membership/chat-exchange";
const BATCH: usize = 6;
const ANCHOR_BATCH: usize = 1;
const MAX_SENDERS: usize = 64;
const MAX_INTERACTION_EXECUTORS: usize = 32;
const MAX_OUTBOX: usize = 64;
const MAX_HISTORY: usize = 256;
const MAX_REPORTS: usize = 1024;
const WIRE_BYTES: usize = 1024 * 1024;
const FRESH: Duration = Duration::from_secs(4);
const TICK: Duration = Duration::from_secs(1);

pub(super) struct Network {
    broker: Mutex<broker::Broker>,
    checks: Mutex<confirmation::Checks>,
    // Keep an older quorum read from reaching the broker after a newer exchange.
    dispatch: tokio::sync::Mutex<()>,
    node: Mutex<Node>,
    epoch: String,
    store: store::Store,
}

impl Network {
    pub fn new(path: PathBuf) -> Self {
        Self {
            broker: Default::default(),
            checks: Default::default(),
            dispatch: Default::default(),
            node: Default::default(),
            epoch: acheflow_media_api::workspace::new_token(),
            store: store::Store::new(path),
        }
    }
}

#[derive(Default)]
struct Node {
    workspace: String,
    project_id: ProjectId,
    directory: Option<(Instant, Vec<ChatSender>)>,
    interaction_directory: Vec<InteractionExecutor>,
    history: VecDeque<OriginEntry>,
    challenges: Vec<acheflow_media_api::remote_chat::Challenge>,
    next_outgoing: usize,
    next_lookup: usize,
    next_candidate: usize,
    leader: Option<String>,
    awaiting: BTreeMap<String, Awaiting>,
    reports: VecDeque<Report>,
}

struct Awaiting {
    instruction: String,
    coordinator_id: String,
    node_epoch: String,
    replicated: bool,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct OriginEntry {
    #[serde(default)]
    subject: Option<(acheflow_media_api::access::Session, u64)>,
    #[serde(default)]
    authorization: Option<routing::Authorization>,
    send: WorkspaceCommand,
    expires_at_ms: u64,
    outcome: Option<SendOutcome>,
}

fn history(store: &store::Store, workspace: &str) -> Result<VecDeque<OriginEntry>, Error> {
    let entries: VecDeque<OriginEntry> = store.load(workspace, "origin")?;
    let mut ids = BTreeSet::new();
    if entries.len() > MAX_HISTORY
        || entries
            .iter()
            .any(|entry| !ids.insert(entry.send.request_id()))
    {
        return Err(store::unavailable());
    }
    Ok(entries)
}

fn storage_key(workspace: &str, project: &ProjectId) -> String {
    openssl::sha::sha256(format!("{workspace}/{}", project.as_str()).as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn switch_workspace(
    node: &mut Node,
    store: &store::Store,
    workspace: &str,
    project: &ProjectId,
) -> Result<(), Error> {
    if node.workspace != workspace || node.project_id != *project {
        let key = storage_key(workspace, project);
        let reports: VecDeque<Report> = store.load(&key, "reports")?;
        if reports.len() > MAX_REPORTS {
            return Err(store::unavailable());
        }
        *node = Node {
            workspace: workspace.into(),
            project_id: project.clone(),
            history: history(store, &key)?,
            reports,
            ..Node::default()
        };
    }
    Ok(())
}

pub(super) fn routes() -> Router<Arc<Access>> {
    Router::new()
        .route(PATH, post(peer_exchange))
        .layer(DefaultBodyLimit::max(WIRE_BYTES))
}

async fn peer_exchange(
    State(access): State<Arc<Access>>,
    headers: HeaderMap,
    Json(request): Json<Exchange>,
) -> Result<Json<ExchangePage>, Error> {
    let token = bearer(&headers)
        .ok_or(Error(401, "A server credential is required."))?
        .to_owned();
    tokio::task::spawn_blocking(move || legacy_exchange(&access, Some(&token), request))
        .await
        .map_err(|_| store::unavailable())?
        .map(Json)
}

fn legacy_exchange(
    access: &Access,
    token: Option<&str>,
    request: Exchange,
) -> Result<ExchangePage, Error> {
    let (actor, roster) = access
        .registry
        .chat_routing_roster(token, &request.workspace_id)?;
    if access
        .registry
        .workspace_group(&request.workspace_id)
        .is_some()
    {
        return Err(Error(409, "Chat exchange requires the workspace leader."));
    }
    validate_exchange(&actor, &request, false)?;
    let active = access.host.runtime.workspace.read().unwrap();
    let workspace = active
        .as_ref()
        .filter(|workspace| {
            workspace.id == request.workspace_id && workspace.project_id == request.project_id
        })
        .ok_or(Error(409, "Project is not active on the coordinator."))?;
    let rules = access.shared_workspace_rules(workspace);
    let mut request = request;
    let replies = std::mem::take(&mut request.confirmations);
    let mut broker = access.remote_chat.broker.lock().unwrap();
    let policy = broker::DispatchPolicy {
        rules: &rules,
        assigned_server: None,
        interaction_server: None,
        assignment_revision: None,
    };
    let mut page = broker.exchange_durable(
        &access.remote_chat.store,
        &actor,
        &roster,
        request,
        policy,
        now(),
    )?;
    drop(active);
    access.remote_chat.checks.lock().unwrap().exchange(
        access,
        |work| broker.issuer(work, &roster, policy),
        &actor,
        replies,
        &mut page,
    );
    Ok(page)
}

pub(super) async fn anchored_exchange(
    access: &Access,
    actor: &str,
    roster: &acheflow_media_api::server_membership::ServerRoster,
    request: Exchange,
) -> Result<ExchangePage, Error> {
    validate_exchange(actor, &request, true)?;
    let _dispatch = access.remote_chat.dispatch.lock().await;
    let workspace = request.workspace_id.clone();
    let assignment = workspace_quorum::chat_dispatch(access, &workspace).await?;
    if assignment.project_id != request.project_id {
        return Err(Error(409, "Project is not active on the coordinator."));
    }
    let mut broker = access.remote_chat.broker.lock().unwrap().clone();
    broker.restore_ledger(
        &workspace,
        &assignment.project_id,
        assignment.scope.clone(),
        &assignment.ledger,
    );
    let page = broker.exchange(
        actor,
        roster,
        request,
        broker::DispatchPolicy {
            rules: &assignment.rules,
            assigned_server: assignment.assigned_server.as_deref(),
            interaction_server: assignment.interaction_server.as_deref(),
            assignment_revision: Some(assignment.revision),
        },
        now(),
    );
    let changes = broker.ledger_changes(&assignment.ledger);
    workspace_quorum::commit_chat(access, &workspace, &assignment, changes).await?;
    if !active(access, &workspace, &assignment.project_id) {
        return Err(Error(409, "Project is not active on the coordinator."));
    }
    *access.remote_chat.broker.lock().unwrap() = broker;
    Ok(page)
}

fn active(access: &Access, workspace: &str, project: &ProjectId) -> bool {
    access
        .host
        .runtime
        .workspace
        .read()
        .unwrap()
        .as_ref()
        .is_some_and(|w| w.id == workspace && w.project_id == *project)
}

fn permits(actor: &acheflow_media_api::access::Session, send: &WorkspaceCommand) -> bool {
    let p = Principal(actor.clone());
    match send {
        WorkspaceCommand::Chat(_) => p.allows(P::ServerChatSend),
        WorkspaceCommand::Interaction(_) => p.all(&[P::InteractiveManage, P::ScenesManage]),
    }
}

pub(super) fn subject(
    a: &Access,
    w: &str,
    worker: &str,
    send: &WorkspaceCommand,
) -> Option<acheflow_media_api::access::Session> {
    if send.route()?.server_id != worker {
        return None;
    }
    let node = a.remote_chat.node.lock().ok()?;
    if node.workspace != w || !active(a, w, &node.project_id) {
        return None;
    }
    let entry = node
        .history
        .iter()
        .find(|e| e.outcome.is_none() && e.expires_at_ms > now() && &e.send == send)?;
    let (actor, epoch) = entry.subject.as_ref()?;
    (a.registry.attest(actor, now()) == Some(*epoch) && permits(actor, send)).then(|| actor.clone())
}

pub(super) async fn current_assignment(
    access: &Access,
    workspace: &str,
    project: &ProjectId,
    worker: &str,
    revision: u64,
    id: &str,
    send: &WorkspaceCommand,
) -> Option<String> {
    let d = workspace_quorum::chat_dispatch(access, workspace)
        .await
        .ok()?;
    let assigned = if matches!(send, WorkspaceCommand::Interaction(_)) {
        d.interaction_server
    } else {
        d.assigned_server
    };
    if d.project_id != *project
        || d.revision != revision
        || assigned.is_some_and(|s| s != worker)
        || send.route()?.server_id != worker
        || send.route()?.coordinator_id != access.server_id()
    {
        return None;
    }
    d.ledger.source(id, send, now())
}

fn valid_target(target: &str) -> bool {
    target
        .split_once(':')
        .is_some_and(|(provider, channel)| valid_provider_id(provider) && valid_id(channel, 128))
}

pub(crate) fn valid_interaction_id(id: &str) -> bool {
    id.split_once(':').is_some_and(|(provider, local)| {
        (provider == "acheflow" || valid_provider_id(provider)) && valid_id(local, 128)
    })
}

fn validate_exchange(actor: &str, request: &Exchange, replicated: bool) -> Result<(), Error> {
    if request.version != VERSION {
        return Err(Error(426, "Unsupported remote chat protocol."));
    }
    let batch = if replicated { ANCHOR_BATCH } else { BATCH };
    let valid_ref = |sender: &acheflow_media_api::control::ChatSenderRef| {
        valid_id(&sender.client_id, 128)
            && sender.generation > 0
            && valid_id(&sender.connection_id, 128)
    };
    if request.confirmations.len() > if replicated { 0 } else { BATCH }
        || !valid_id(&request.node_epoch, 64)
        || request.senders.len() > MAX_SENDERS
        || request.interaction_executors.len()
            > if replicated {
                MAX_INTERACTION_EXECUTORS
            } else {
                0
            }
        || request.outgoing.len() > batch
        || request.reports.len() > batch
        || request.lookup.len() > if replicated { BATCH } else { 0 }
        || request.lookup.iter().any(|id| !valid_id(id, 160))
        || request.senders.iter().any(|sender| {
            sender.sender.route.is_some()
                || sender.server_name.is_some()
                || !valid_target(&sender.target)
                || !valid_id(&sender.account_id, 128)
                || !valid_ref(&sender.sender)
                || sender.channel_label.as_ref().is_some_and(|label| {
                    label.trim().is_empty()
                        || label.len() > 256
                        || label.chars().any(char::is_control)
                })
        })
        || request.interaction_executors.iter().any(|executor| {
            executor.target.route.is_some()
                || executor.server_name.is_some()
                || match (&executor.target.client, &executor.connection) {
                    (None, None) => {
                        executor.interactions.len() > 128
                            || executor
                                .interactions
                                .iter()
                                .any(|id| !valid_interaction_id(id))
                    }
                    (Some(client), Some(connection)) => {
                        !valid_ref(client)
                            || client.route.is_some()
                            || !executor.interactions.is_empty()
                            || client.connection_id != connection.id
                            || !valid_provider_id(&connection.provider)
                            || !valid_id(&connection.channel_id, 128)
                            || !valid_id(&connection.account_id, 128)
                            || !connection
                                .capabilities
                                .contains(&Capability::InteractionTrigger)
                    }
                    _ => true,
                }
        })
        || request.outgoing.iter().any(|command| {
            !valid_id(command.request_id(), 160)
                || command.route().is_none_or(|route| {
                    !valid_id(&route.server_id, 32)
                        || !valid_id(&route.coordinator_id, 32)
                        || !valid_id(&route.coordinator_epoch, 64)
                        || !valid_id(&route.node_epoch, 64)
                })
                || match command {
                    WorkspaceCommand::Chat(send) => {
                        !valid_target(&send.target)
                            || !valid_ref(&send.sender)
                            || send.text.trim().is_empty()
                            || send.text.len() > 8192
                            || (!replicated || !routed(&send.request_id))
                                && send
                                    .sender
                                    .route
                                    .as_ref()
                                    .is_some_and(|route| route.server_id == actor)
                    }
                    WorkspaceCommand::Interaction(request) => {
                        !replicated
                            || !valid_interaction_id(&request.interaction_id)
                            || request
                                .executor
                                .client
                                .as_ref()
                                .is_some_and(|client| !valid_ref(client) || client.route.is_some())
                    }
                }
        })
        || request.reports.iter().any(|report| {
            !valid_id(&report.id, 64)
                || !valid_id(&report.coordinator_id, 32)
                || !valid_id(&report.node_epoch, 64)
                || report.replicated != replicated
                || (!replicated && report.outcome.is_none())
                || matches!(&report.outcome,
                    Some(SendOutcome::Sent { external_id: Some(id) }) if !valid_id(id, 256)
                )
        })
    {
        return Err(Error(400, "Invalid remote chat exchange."));
    }
    Ok(())
}

fn legacy_coordinator(access: &Access) -> Option<String> {
    match access.registry.upstream() {
        Some(upstream) if !upstream.revoked => upstream.roster.map(|roster| roster.coordinator_id),
        Some(_) => None,
        None => Some(access.server_id()),
    }
}

fn chat_coordinator(access: &Access, workspace: &str, node: &Node) -> Option<String> {
    if access.registry.workspace_group(workspace).is_some() {
        node.leader
            .as_ref()
            .filter(|leader| workspace_quorum::chat_candidates(access, workspace).contains(leader))
            .cloned()
    } else {
        legacy_coordinator(access)
    }
}

fn in_scope(send: &WorkspaceCommand, coordinator: Option<&str>) -> bool {
    send.route()
        .is_some_and(|route| Some(route.coordinator_id.as_str()) == coordinator)
}

pub(super) fn directory(access: &Access, workspace: &str, project: &ProjectId) -> Vec<ChatSender> {
    let node = access.remote_chat.node.lock().unwrap();
    let coordinator = chat_coordinator(access, workspace, &node);
    node.directory
        .as_ref()
        .filter(|(until, _)| {
            node.workspace == workspace && node.project_id == *project && *until > Instant::now()
        })
        .map_or_else(Vec::new, |(_, senders)| {
            senders
                .iter()
                .filter(|sender| {
                    sender.sender.route.as_ref().is_some_and(|route| {
                        Some(route.coordinator_id.as_str()) == coordinator.as_deref()
                            && access
                                .registry
                                .remote_target_matches_workspace(&route.server_id, workspace)
                    })
                })
                .cloned()
                .collect()
        })
}

pub(super) fn queue(
    access: &Access,
    actor: Option<&acheflow_media_api::access::Session>,
    workspace: &str,
    project_id: &ProjectId,
    send: SendRequest,
) -> Result<bool, String> {
    queue_command(access, actor, workspace, project_id, send.into())
}

pub(super) fn queue_interaction(
    access: &Access,
    actor: Option<&acheflow_media_api::access::Session>,
    workspace: &str,
    project_id: &ProjectId,
    command: InteractionRequest,
) -> Result<bool, String> {
    if !valid_interaction_id(&command.interaction_id)
        || access.registry.workspace_group(workspace).is_none()
    {
        return Err("unavailable: workspace interaction routing is unavailable".into());
    }
    queue_command(
        access,
        actor,
        workspace,
        project_id,
        WorkspaceCommand::Interaction(command),
    )
}

fn target_is_active(access: &Access, workspace: &str, id: &str) -> bool {
    id == access.server_id()
        || access
            .registry
            .remote_target_matches_workspace(id, workspace)
}

pub(super) fn interaction_directory(
    access: &Access,
    workspace: &str,
    project: &ProjectId,
) -> Vec<InteractionExecutor> {
    let node = access.remote_chat.node.lock().unwrap();
    if node.workspace != workspace
        || node.project_id != *project
        || node
            .directory
            .as_ref()
            .is_none_or(|(until, _)| *until <= Instant::now())
    {
        return Vec::new();
    }
    let leader = chat_coordinator(access, workspace, &node);
    node.interaction_directory
        .iter()
        .filter(|offer| {
            offer.target.route.as_ref().is_some_and(|route| {
                leader.as_deref() == Some(&route.coordinator_id)
                    && target_is_active(access, workspace, &route.server_id)
            })
        })
        .cloned()
        .collect()
}

fn delivery_key(id: &str) -> Option<&str> {
    id.split_once(':')?.1.strip_prefix("route-")
}

fn routed(id: &str) -> bool {
    delivery_key(id).is_some()
}

pub(super) fn route(
    a: &Access,
    auth: routing::Authorization,
    id: String,
    text: String,
) -> Result<Option<SendOutcome>, Error> {
    let w = &auth.stream.workspace_id;
    let project = auth.stream.project_id.as_ref().ok_or_else(denied)?;
    if !auth.current(a) {
        return Err(denied());
    }
    {
        let node = a.remote_chat.node.lock().unwrap();
        if node.workspace == *w
            && node.project_id == *project
            && let Some(old) = node.history.iter().find(|e| e.send.request_id() == id)
        {
            if old
                .authorization
                .as_ref()
                .is_none_or(|x| x.target != auth.target || x.stream != auth.stream)
                || !matches!(&old.send,WorkspaceCommand::Chat(send) if send.text==text)
            {
                return Err(Error(409, "Delivery already bound."));
            }
            return Ok(old.outcome.clone());
        }
    }
    let sender = a
        .remote_chat
        .broker
        .lock()
        .unwrap()
        .route_sender(w, project, &auth)
        .ok_or(Error(409, "Action instance unavailable."))?;
    let send = SendRequest {
        request_id: id,
        target: sender.target,
        sender: sender.sender,
        text,
    };
    enqueue(a, w, project, send.into(), Some(auth.clone()), None)
        .map_err(|_| Error(409, "Cannot queue action."))?;
    Ok(None)
}

pub(super) fn route_interaction(
    a: &Access,
    auth: routing::Authorization,
    request: InteractionRequest,
) -> Result<Option<SendOutcome>, Error> {
    let w = &auth.stream.workspace_id;
    let project = auth.stream.project_id.as_ref().ok_or_else(denied)?;
    if !auth.current(a)
        || !interaction_directory(a, w, project).iter().any(|offer| {
            offer.target == request.executor && offer.supports(&request.interaction_id)
        })
    {
        return Err(denied());
    }
    enqueue(
        a,
        w,
        project,
        WorkspaceCommand::Interaction(request),
        Some(auth.clone()),
        None,
    )
    .map_err(|_| Error(409, "Cannot queue interaction."))?;
    Ok(None)
}

pub(super) async fn verify_route(
    a: &Access,
    w: &str,
    project: &ProjectId,
    worker: &str,
    revision: u64,
    send: &WorkspaceCommand,
) -> Option<routing::Authorization> {
    let d = workspace_quorum::chat_dispatch(a, w).await.ok()?;
    if d.project_id != *project
        || d.revision != revision
        || (if matches!(send, WorkspaceCommand::Interaction(_)) {
            &d.interaction_server
        } else {
            &d.assigned_server
        })
        .as_ref()
        .is_some_and(|id| id != worker)
        || send.route()?.server_id != worker
        || !d.ledger.issued(&a.server_id(), send, now())
    {
        return None;
    }
    let auth = {
        let node = a.remote_chat.node.lock().unwrap();
        if node.workspace != w || node.project_id != *project {
            return None;
        }
        node.history
            .iter()
            .find(|e| e.outcome.is_none() && &e.send == send)?
            .authorization
            .clone()?
    };
    (auth.term == d.scope.1 && auth.current(a)).then_some(auth)
}

fn queue_command(
    access: &Access,
    actor: Option<&acheflow_media_api::access::Session>,
    workspace: &str,
    project: &ProjectId,
    send: WorkspaceCommand,
) -> Result<bool, String> {
    if routed(send.request_id()) {
        return Err("invalid_argument: reserved delivery id".into());
    }
    enqueue(access, workspace, project, send, None, actor)
}
fn enqueue(
    access: &Access,
    workspace: &str,
    project: &ProjectId,
    send: WorkspaceCommand,
    authorization: Option<routing::Authorization>,
    actor: Option<&acheflow_media_api::access::Session>,
) -> Result<bool, String> {
    if !active(access, workspace, project) {
        return Err("conflict: inactive project".into());
    }
    let target_matches = send
        .route()
        .is_some_and(|route| target_is_active(access, workspace, &route.server_id));
    let mut node = access.remote_chat.node.lock().unwrap();
    let store = &access.remote_chat.store;
    switch_workspace(&mut node, store, workspace, project).map_err(|error| error.1.to_owned())?;
    let coordinator = chat_coordinator(access, workspace, &node);
    if let Some(entry) = node
        .history
        .iter()
        .find(|entry| entry.send.request_id() == send.request_id())
    {
        return if entry.send == send {
            Ok(false)
        } else {
            Err("conflict: request id reused with different arguments".into())
        };
    }
    if !target_matches
        || !in_scope(&send, coordinator.as_deref())
        || authorization.is_none()
            && !node.directory.as_ref().is_some_and(|(until, senders)| {
                *until > Instant::now()
                    && match &send {
                        WorkspaceCommand::Chat(send) => senders.iter().any(|sender| {
                            sender.target == send.target && sender.sender == send.sender
                        }),
                        WorkspaceCommand::Interaction(request) => {
                            node.interaction_directory.iter().any(|offer| {
                                offer.target == request.executor
                                    && offer.supports(&request.interaction_id)
                            })
                        }
                    }
            })
    {
        return Err("unavailable: selected remote executor is no longer available".into());
    }
    if node
        .history
        .iter()
        .filter(|entry| entry.outcome.is_none())
        .count()
        >= MAX_OUTBOX
    {
        return Err("unavailable: remote chat queue is full".into());
    }
    let mut next = node.history.clone();
    if next.len() == MAX_HISTORY {
        let oldest = next
            .iter()
            .position(|entry| entry.outcome.is_some())
            .ok_or("unavailable: remote chat queue is full")?;
        next.remove(oldest);
    }
    let subject = if authorization.is_none() {
        let s = actor
            .filter(|s| s.project_id == *project && permits(s, &send))
            .ok_or("forbidden: missing project subject")?;
        let epoch = access
            .registry
            .attest(s, now())
            .ok_or("forbidden: expired authority")?;
        Some((s.clone(), epoch))
    } else {
        None
    };
    next.push_back(OriginEntry {
        subject,
        authorization,
        send,
        expires_at_ms: now().saturating_add(broker::COMMAND_MS + 5_000),
        outcome: None,
    });
    store
        .save(&storage_key(workspace, project), "origin", &next)
        .map_err(|error| error.1.to_owned())?;
    node.history = next;
    Ok(true)
}

pub(super) fn restore(
    access: &Access,
    workspace: &str,
    project: &ProjectId,
    interaction: &mut acheflow_control::interaction::Interaction,
) {
    let Ok(entries) = history(&access.remote_chat.store, &storage_key(workspace, project)) else {
        return;
    };
    for entry in entries {
        let WorkspaceCommand::Chat(send) = &entry.send else {
            continue;
        };
        let timestamp = entry
            .send
            .request_id()
            .split_once(':')
            .and_then(|(time, _)| time.parse().ok())
            .unwrap_or_default();
        if interaction
            .begin_send(
                &send.request_id,
                &send.text,
                std::slice::from_ref(&send.target),
                timestamp,
            )
            .is_ok()
            && let Some(outcome) = entry.outcome
        {
            apply_outcome(interaction, send, outcome);
        }
    }
}

pub(super) async fn sync(access: Arc<Access>, shutdown: crate::Shutdown) {
    let mut ticks = tokio::time::interval(TICK);
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = shutdown.cancelled() => return,
            _ = ticks.tick() => refresh(&access).await,
        }
    }
}

pub(super) async fn refresh(access: &Access) {
    if !access.registry.has_server_membership() {
        return;
    }
    let workspace = access
        .host
        .runtime
        .workspace
        .read()
        .unwrap()
        .as_ref()
        .map(|workspace| (workspace.id.clone(), workspace.project_id.clone()));
    let Some((workspace, project_id)) = workspace else {
        *access.remote_chat.node.lock().unwrap() = Node::default();
        access.remote_chat.broker.lock().unwrap().reset();
        return;
    };
    let executors = access
        .host
        .client_execution
        .lock()
        .unwrap()
        .connections(&workspace, now());
    let upstream = access.registry.upstream();
    let anchored = access.registry.workspace_group(&workspace).is_some();
    let interaction_executors = if anchored {
        interaction_offers(access, &workspace, &executors)
    } else {
        Vec::new()
    };
    if !anchored
        && let Some(upstream) = &upstream
        && !access
            .registry
            .coordinator_matches_workspace(&upstream.token, &workspace)
    {
        let mut node = access.remote_chat.node.lock().unwrap();
        node.directory = None;
        return;
    }
    let batch = if anchored { ANCHOR_BATCH } else { BATCH };
    let (coordinator_id, request) = {
        let mut node = access.remote_chat.node.lock().unwrap();
        if switch_workspace(
            &mut node,
            &access.remote_chat.store,
            &workspace,
            &project_id,
        )
        .is_err()
        {
            return;
        }
        let coordinator_id = if anchored {
            let candidates = workspace_quorum::chat_candidates(access, &workspace);
            node.leader
                .as_ref()
                .filter(|leader| candidates.contains(leader))
                .cloned()
                .or_else(|| {
                    workspace_quorum::chat_leader_hint(access, &workspace)
                        .filter(|leader| candidates.contains(leader))
                })
                .or_else(|| {
                    if candidates.is_empty() {
                        return None;
                    }
                    let candidate = candidates[node.next_candidate % candidates.len()].clone();
                    node.next_candidate = node.next_candidate.wrapping_add(1);
                    Some(candidate)
                })
        } else {
            legacy_coordinator(access)
        };
        collect_reports(access, &workspace, &mut node, now());
        let pending: Vec<_> = node
            .history
            .iter()
            .filter(|entry| {
                entry.outcome.is_none()
                    && in_scope(&entry.send, coordinator_id.as_deref())
                    && (anchored || matches!(&entry.send, WorkspaceCommand::Chat(_)))
            })
            .collect();
        let count = pending.len().min(batch);
        let start = if pending.is_empty() {
            0
        } else {
            node.next_outgoing % pending.len()
        };
        let outgoing: Vec<_> = pending
            .iter()
            .cycle()
            .skip(start)
            .take(count)
            .map(|entry| entry.send.clone())
            .collect();
        node.next_outgoing = start + count;
        let lookup = if anchored {
            let current = now();
            let eligible: Vec<_> = node
                .history
                .iter()
                .filter(|entry| {
                    matches!(entry.outcome, None | Some(SendOutcome::Unknown {}))
                        && current < entry.expires_at_ms.saturating_add(broker::RETENTION_MS)
                        && !outgoing
                            .iter()
                            .any(|send| send.request_id() == entry.send.request_id())
                })
                .collect();
            let count = eligible.len().min(BATCH);
            let start = if eligible.is_empty() {
                0
            } else {
                node.next_lookup % eligible.len()
            };
            let lookup = eligible
                .iter()
                .cycle()
                .skip(start)
                .take(count)
                .map(|entry| entry.send.request_id().to_owned())
                .collect();
            node.next_lookup = start + count;
            lookup
        } else {
            Vec::new()
        };
        let confirmations = if anchored {
            vec![]
        } else {
            confirmation::answer(access, &mut node)
        };
        let request = Exchange {
            confirmations,
            version: VERSION,
            workspace_id: workspace.clone(),
            project_id: project_id.clone(),
            node_epoch: access.remote_chat.epoch.clone(),
            senders: crate::client_bridge::chat_senders(&executors)
                .into_iter()
                .take(MAX_SENDERS)
                .collect(),
            outgoing,
            interaction_executors,
            lookup,
            reports: node
                .reports
                .iter()
                .filter(|report| {
                    if anchored {
                        report.replicated
                    } else {
                        !report.replicated
                            && Some(report.coordinator_id.as_str()) == coordinator_id.as_deref()
                    }
                })
                .take(batch)
                .cloned()
                .collect(),
        };
        (coordinator_id, request)
    };
    let submitted: BTreeSet<_> = request
        .outgoing
        .iter()
        .map(|send| send.request_id().to_owned())
        .collect();
    let reports = request.reports.clone();
    let started = Instant::now();
    let result = if anchored {
        anchored_page(access, &workspace, coordinator_id.as_deref(), request).await
    } else {
        match &upstream {
            Some(upstream) if !upstream.revoked && upstream.roster.is_some() => {
                forward(access, &upstream.endpoint, &upstream.token, request).await
            }
            Some(_) => Err(Error(503, "Remote chat coordinator is unavailable.")),
            None => legacy_exchange(access, None, request),
        }
    };
    if !access.host.owns(&workspace) {
        return;
    }
    if !active(access, &workspace, &project_id) {
        return;
    }
    let mut page = result
        .ok()
        .filter(|page| page.workspace_id == workspace && page.project_id == project_id);
    let completed = {
        let mut node = access.remote_chat.node.lock().unwrap();
        if node.workspace != workspace || node.project_id != project_id {
            return;
        }
        let mut results = BTreeMap::new();
        if anchored {
            node.leader = page.as_ref().and(coordinator_id.clone());
            if node.leader.is_none() {
                node.directory = None;
                node.interaction_directory.clear();
            }
        }
        if let Some(page) = &mut page {
            let received = if anchored { Instant::now() } else { started };
            node.challenges = std::mem::take(&mut page.challenges);
            node.directory = Some((received + FRESH, std::mem::take(&mut page.senders)));
            node.interaction_directory = std::mem::take(&mut page.interaction_executors);
            if !reports.is_empty() {
                let mut next = node.reports.clone();
                next.retain(|report| !reports.contains(report));
                if access
                    .remote_chat
                    .store
                    .save(&storage_key(&workspace, &project_id), "reports", &next)
                    .is_ok()
                {
                    node.reports = next;
                }
            }
            results.extend(
                page.results
                    .drain(..)
                    .map(|result| (result.request_id, result.outcome)),
            );
        }
        let current = now();
        let mut completed = Vec::new();
        for (index, entry) in node.history.iter().enumerate() {
            let outcome = match entry.outcome {
                None => results.remove(entry.send.request_id()).or_else(|| {
                    (entry.expires_at_ms <= current
                        && (anchored
                            || submitted.contains(entry.send.request_id())
                            || !in_scope(&entry.send, coordinator_id.as_deref())))
                    .then_some(SendOutcome::Unknown {})
                }),
                Some(SendOutcome::Unknown {}) if anchored => results
                    .remove(entry.send.request_id())
                    .filter(|outcome| !matches!(outcome, SendOutcome::Unknown {})),
                _ => None,
            };
            if let Some(outcome) = outcome {
                completed.push((index, entry.send.clone(), outcome));
            }
        }
        if !completed.is_empty() {
            let mut next = node.history.clone();
            for (index, _, outcome) in &completed {
                next[*index].outcome = Some(outcome.clone());
            }
            if access
                .remote_chat
                .store
                .save(&storage_key(&workspace, &project_id), "origin", &next)
                .is_ok()
            {
                node.history = next;
            } else {
                completed.clear();
            }
        }
        completed
    };
    for (_, send, outcome) in completed {
        record(access, &workspace, &project_id, &send, outcome);
    }
    let Some(page) = page else {
        return;
    };
    for assigned in page.take {
        accept(
            access,
            &workspace,
            upstream.as_ref().map(|upstream| upstream.token.as_str()),
            if anchored {
                coordinator_id.as_deref()
            } else {
                None
            },
            assigned,
        )
        .await;
    }
}

fn interaction_offers(
    access: &Access,
    workspace: &str,
    executors: &[acheflow_extension_api::client_execution::ExecutorStatus],
) -> Vec<InteractionExecutor> {
    let mut offers = Vec::new();
    {
        let state = access.host.services.lock().unwrap();
        if state.owner.as_deref() != Some(workspace) {
            return offers;
        }
        let interactions: Vec<_> = state
            .integrations
            .interactions()
            .into_iter()
            .filter(|entry| {
                entry.enabled
                    && entry.id.split_once(':').is_some_and(|(provider, _)| {
                        provider == "acheflow" || state.instances.contains_key(provider)
                    })
            })
            .map(|entry| entry.id)
            .collect();
        if !interactions.is_empty() {
            offers.push(InteractionExecutor {
                target: InteractionTarget {
                    route: None,
                    client: None,
                },
                server_name: None,
                interactions,
                connection: None,
            });
        }
    }
    offers.extend(
        executors
            .iter()
            .filter(|executor| !executor.client_id.starts_with("server-"))
            .flat_map(|executor| {
                executor
                    .connections
                    .iter()
                    .filter(|&connection| {
                        connection
                            .capabilities
                            .contains(&Capability::InteractionTrigger)
                    })
                    .map(|connection| InteractionExecutor {
                        target: InteractionTarget {
                            route: None,
                            client: Some(acheflow_media_api::control::ChatSenderRef {
                                client_id: executor.client_id.clone(),
                                generation: executor.generation,
                                connection_id: connection.id.clone(),
                                route: None,
                            }),
                        },
                        server_name: None,
                        interactions: Vec::new(),
                        connection: Some(acheflow_extension_api::client_execution::Connection {
                            channel_label: None,
                            player_url: None,
                            stream_id: None,
                            capabilities: [Capability::InteractionTrigger].into(),
                            ..connection.clone()
                        }),
                    })
            })
            .take(MAX_INTERACTION_EXECUTORS - offers.len()),
    );
    offers
}

async fn anchored_page(
    access: &Access,
    workspace: &str,
    coordinator: Option<&str>,
    exchange: Exchange,
) -> Result<ExchangePage, Error> {
    let unavailable = || Error(503, "Workspace chat leader is unavailable.");
    let leader = coordinator.ok_or_else(unavailable)?;
    match chat::call(
        access,
        workspace,
        leader,
        AnchorRequest::Exchange { exchange },
    )
    .await?
    {
        AnchorResponse::Page { page } => Ok(page),
        _ => Err(unavailable()),
    }
}

async fn forward(
    access: &Access,
    endpoint: &str,
    token: &str,
    request: Exchange,
) -> Result<ExchangePage, Error> {
    let offline = || Error(502, "Cannot reach the remote chat coordinator.");
    let response = access
        .membership_link
        .client
        .post(format!("{endpoint}{PATH}"))
        .timeout(Duration::from_secs(2))
        .header("x-acheflow-request", "1")
        .bearer_auth(token)
        .json(&request)
        .send()
        .await
        .map_err(|_| offline())?;
    if !response.status().is_success() {
        return Err(offline());
    }
    let reply = read_limited_reply(response, WIRE_BYTES).await?;
    if !access
        .registry
        .upstream()
        .is_some_and(|upstream| !upstream.revoked && upstream.token == token)
    {
        return Err(offline());
    }
    Ok(reply)
}

fn collect_reports(access: &Access, workspace: &str, node: &mut Node, time: u64) {
    let mut registry = access.host.client_execution.lock().unwrap();
    let mut reports = Vec::new();
    for (id, awaiting) in &node.awaiting {
        if node.reports.len() + reports.len() >= MAX_REPORTS {
            break;
        }
        let outcome = match registry.instruction(workspace, &awaiting.instruction, time) {
            Some(info) => match info.state {
                InstructionState::Queued | InstructionState::InFlight => continue,
                InstructionState::Sent => SendOutcome::Sent {
                    external_id: info.external_id.filter(|id| valid_id(id, 256)),
                },
                InstructionState::Unknown => SendOutcome::Unknown {},
                _ => SendOutcome::Rejected {},
            },
            None => SendOutcome::Unknown {},
        };
        reports.push(Report {
            id: id.clone(),
            coordinator_id: awaiting.coordinator_id.clone(),
            node_epoch: awaiting.node_epoch.clone(),
            outcome: Some(outcome),
            replicated: awaiting.replicated,
        });
    }
    drop(registry);
    if !reports.is_empty() && persist_reports(&access.remote_chat.store, node, &reports).is_ok() {
        for report in reports {
            node.awaiting.remove(&report.id);
        }
    }
}

fn persist_reports(store: &store::Store, node: &mut Node, reports: &[Report]) -> Result<(), Error> {
    if node.reports.len() + reports.len() > MAX_REPORTS {
        return Err(store::unavailable());
    }
    let mut next = node.reports.clone();
    next.extend(reports.iter().cloned());
    store.save(
        &storage_key(&node.workspace, &node.project_id),
        "reports",
        &next,
    )?;
    node.reports = next;
    Ok(())
}

async fn accept(
    access: &Access,
    workspace: &str,
    token: Option<&str>,
    leader: Option<&str>,
    assigned: AssignedSend,
) {
    if assigned.workspace_id != workspace || !active(access, workspace, &assigned.project_id) {
        return;
    }
    let send = assigned.send;
    let Some(route) = send.route() else {
        return;
    };
    let mut subject = None;
    let mut routed_actor = None;
    let mut deadline = assigned.expires_at_ms;
    let verified = match (leader, assigned.assignment_revision) {
        (Some(leader), Some(revision))
            if route.coordinator_id == leader
                && route.server_id == access.server_id()
                && route.node_epoch == access.remote_chat.epoch
                && now() < assigned.expires_at_ms =>
        {
            if routed(send.request_id()) {
                if let Ok(AnchorResponse::Authorized { authorization }) = chat::call(
                    access,
                    workspace,
                    leader,
                    AnchorRequest::Authorize {
                        project_id: assigned.project_id.clone(),
                        revision,
                        send: Box::new(send.clone()),
                    },
                )
                .await
                {
                    deadline = deadline.min(authorization.expires_at_ms);
                    routed_actor = Some(authorization.actor.clone());
                    authorization.stream.workspace_id == workspace
                        && authorization.stream.project_id.as_ref() == Some(&assigned.project_id)
                        && authorization.accepts(access, &send).await
                } else {
                    false
                }
            } else if let Ok(AnchorResponse::Source { server }) = chat::call(
                access,
                workspace,
                leader,
                AnchorRequest::Verify {
                    project_id: assigned.project_id.clone(),
                    revision,
                    id: assigned.id.clone(),
                    send: Box::new(send.clone()),
                },
            )
            .await
                && let Ok(AnchorResponse::Subject { actor }) = chat::call(
                    access,
                    workspace,
                    &server,
                    AnchorRequest::Subject {
                        send: Box::new(send.clone()),
                    },
                )
                .await
                && actor.server_id == server
                && broker::work_id(&server, send.request_id()) == assigned.id
                && actor.project_id == assigned.project_id
            {
                subject = Some(actor);
                true
            } else {
                false
            }
        }
        _ => false,
    };
    // Never queue an authorization behind an unrelated long-running
    // mutation. A contended executor cannot use a decision made before it.
    let host = &access.host;
    let _operation = access.membership_link.operation.try_lock();
    let _command = host.command_lock.try_lock();
    let _control = host.runtime.control.try_lock();
    let now = now();
    if !active(access, workspace, &assigned.project_id) {
        return;
    }
    let current_link = if access.registry.workspace_group(workspace).is_some() {
        verified
            && (routed_actor
                .as_ref()
                .and_then(|s| access.registry.project_peer(s, now))
                .is_some_and(|p| permits(&p, &send))
                || subject
                    .as_ref()
                    .and_then(|s| access.registry.project_peer(s, now))
                    .is_some_and(|s| permits(&s, &send)))
    } else {
        !routed(send.request_id())
            && assigned.subject.as_ref().is_some_and(|s| {
                s.server_id != access.server_id()
                    && broker::work_id(&s.server_id, send.request_id()) == assigned.id
                    && s.project_id == assigned.project_id
                    && access
                        .registry
                        .project_peer(s, now)
                        .is_some_and(|p| permits(&p, &send))
            })
            && assigned.assignment_revision.is_none()
            && leader.is_none()
            && legacy_coordinator(access).as_deref() == Some(route.coordinator_id.as_str())
            && match (token, access.registry.upstream()) {
                (None, None) => true,
                (Some(token), Some(_)) => {
                    access
                        .registry
                        .coordinator_matches_workspace(token, workspace)
                        && access
                            .registry
                            .remote_target_matches_workspace(&route.coordinator_id, workspace)
                }
                _ => false,
            }
    };
    let result = if _operation.is_ok()
        && _command.is_ok()
        && _control.is_ok()
        && current_link
        && host
            .runtime
            .services
            .ready(acheflow_media_api::server::MODERATION)
        && host.owns(workspace)
        && now < deadline
        && route.server_id == access.server_id()
        && route.node_epoch == access.remote_chat.epoch
    {
        let snapshot = host.snapshot(0, 0);
        let request_id = if routed(send.request_id()) {
            send.request_id().to_owned()
        } else {
            format!("{now}:peer-{}", assigned.id)
        };
        match &send {
            WorkspaceCommand::Chat(send) => snapshot
                .channels
                .into_iter()
                .find(|channel| {
                    channel.key() == send.target
                        && channel
                            .constraints
                            .get("chat.max_chars")
                            .is_none_or(|limit| send.text.chars().count() as u64 <= *limit)
                })
                .and_then(|channel| {
                    let request = ControlRequest {
                        project_id: snapshot.project_id.clone()?,
                        workspace_id: workspace.into(),
                        request_id,
                        expected_revision: snapshot.revision,
                        action: ControlAction::SendChatAs {
                            target: send.target.clone(),
                            sender: send.sender.clone(),
                            text: send.text.clone(),
                        },
                    };
                    crate::client_bridge::enqueue_chat(
                        host,
                        &request,
                        &channel,
                        &send.text,
                        Some(&send.sender),
                        Some(deadline),
                    )
                    .ok()
                })
                .map(Some)
                .ok_or(SendOutcome::Rejected {}),
            WorkspaceCommand::Interaction(request) => {
                if let Some(client) = &request.executor.client {
                    enqueue_interaction(
                        access,
                        workspace,
                        client,
                        &request.interaction_id,
                        request_id,
                        deadline,
                        now,
                    )
                    .map(Some)
                    .map_err(|_| SendOutcome::Rejected {})
                } else {
                    if routed(&request.request_id)
                        && !host
                            .services
                            .lock()
                            .unwrap()
                            .integrations
                            .interactions()
                            .iter()
                            .any(|i| {
                                i.id == request.interaction_id && i.enabled && i.action.is_some()
                            })
                    {
                        Err(SendOutcome::Rejected {})
                    } else {
                        crate::integration_host::trigger_interaction(
                            host,
                            workspace,
                            &request.interaction_id,
                            &request_id,
                            "workspace",
                        )
                        .map(|()| None)
                        .map_err(|_| SendOutcome::Rejected {})
                    }
                }
            }
        }
    } else {
        Err(SendOutcome::Rejected {})
    };
    let mut node = access.remote_chat.node.lock().unwrap();
    let replicated = assigned.assignment_revision.is_some();
    if let Ok(Some(instruction)) = result {
        if replicated {
            let _ = persist_reports(
                &access.remote_chat.store,
                &mut node,
                &[Report {
                    id: assigned.id.clone(),
                    coordinator_id: route.coordinator_id.clone(),
                    node_epoch: route.node_epoch.clone(),
                    outcome: None,
                    replicated,
                }],
            );
        }
        node.awaiting.insert(
            assigned.id,
            Awaiting {
                instruction: instruction.id,
                coordinator_id: route.coordinator_id.clone(),
                node_epoch: route.node_epoch.clone(),
                replicated,
            },
        );
    } else {
        let _ = persist_reports(
            &access.remote_chat.store,
            &mut node,
            &[Report {
                id: assigned.id,
                coordinator_id: route.coordinator_id.clone(),
                node_epoch: route.node_epoch.clone(),
                outcome: Some(
                    result
                        .err()
                        .unwrap_or(SendOutcome::Sent { external_id: None }),
                ),
                replicated,
            }],
        );
    }
}

fn enqueue_interaction(
    access: &Access,
    workspace: &str,
    client: &acheflow_media_api::control::ChatSenderRef,
    interaction_id: &str,
    request_id: String,
    expires_at_ms: u64,
    now: u64,
) -> Result<acheflow_extension_api::client_execution::Instruction, String> {
    use acheflow_extension_api::client_execution::{ClientAction, InstructionRequest};
    let (provider, _) = interaction_id
        .split_once(':')
        .ok_or("invalid interaction id")?;
    let mut registry = access.host.client_execution.lock().unwrap();
    let authorized = registry.connections(workspace, now).iter().any(|executor| {
        executor.client_id == client.client_id
            && executor.generation == client.generation
            && executor.connections.iter().any(|connection| {
                connection.id == client.connection_id
                    && connection.provider == provider
                    && connection
                        .capabilities
                        .contains(&Capability::InteractionTrigger)
            })
    });
    if !authorized {
        return Err("unavailable: interaction executor disconnected or lost permission".into());
    }
    registry.enqueue(
        workspace,
        InstructionRequest {
            id: request_id.clone(),
            request_id: Some(request_id),
            client_id: client.client_id.clone(),
            generation: client.generation,
            connection_id: client.connection_id.clone(),
            action: ClientAction::TriggerInteraction {
                id: interaction_id.into(),
            },
            expires_at_ms,
        },
        now,
    )
}

fn interaction_event_id(access: &Access, request: &InteractionRequest) -> String {
    registry::hash(&format!("{}:{}", access.server_id(), request.request_id))
}

pub(super) fn record_interaction_request(
    access: &Access,
    workspace: &str,
    project_id: &ProjectId,
    request: &InteractionRequest,
) {
    access.host.record_project_event(
        workspace,
        project_id,
        "workspace_interaction",
        acheflow_media_api::project_events::ProjectEvent::InteractionRequested {
            event_id: interaction_event_id(access, request),
            interaction_id: request.interaction_id.clone(),
        },
    );
}

fn record(
    access: &Access,
    workspace: &str,
    project_id: &ProjectId,
    send: &WorkspaceCommand,
    outcome: SendOutcome,
) {
    use acheflow_media_api::project_events::{InteractionOutcome, ProjectEvent};
    match send {
        WorkspaceCommand::Chat(send) => {
            let mut state = access.host.services.lock().unwrap();
            if state.owner.as_deref() == Some(workspace)
                && state.project_id.as_ref() == Some(project_id)
            {
                apply_outcome(&mut state.interaction, send, outcome);
            }
        }
        WorkspaceCommand::Interaction(request) => {
            access.host.record_project_event(
                workspace,
                project_id,
                "workspace_interaction",
                ProjectEvent::Interaction {
                    event_id: interaction_event_id(access, request),
                    interaction_id: request.interaction_id.clone(),
                    outcome: match outcome {
                        SendOutcome::Sent { .. } => InteractionOutcome::Completed,
                        SendOutcome::Rejected {} => InteractionOutcome::Failed,
                        SendOutcome::Unknown {} => InteractionOutcome::Unknown,
                    },
                },
            );
        }
    }
}

fn apply_outcome(
    interaction: &mut acheflow_control::interaction::Interaction,
    send: &SendRequest,
    outcome: SendOutcome,
) {
    let Some((provider, channel)) = send.target.split_once(':') else {
        return;
    };
    let (sent, external_id, error) = match outcome {
        SendOutcome::Sent { external_id } => (Some(true), external_id, None),
        SendOutcome::Rejected {} => (
            Some(false),
            None,
            Some("Remote chat sender rejected the message.".into()),
        ),
        SendOutcome::Unknown {} => (
            None,
            None,
            Some("Remote chat delivery could not be confirmed.".into()),
        ),
    };
    let _ = interaction.delivery(
        provider,
        channel,
        &send.request_id,
        sent,
        external_id,
        error,
    );
}
