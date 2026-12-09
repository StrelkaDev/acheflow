use super::{
    server_membership::{bearer, read_limited_reply},
    *,
};
use acheflow_extension_api::{
    client_execution::{Capability, InstructionState},
    integration::{valid_id, valid_provider_id},
};
use acheflow_media_api::{
    control::{ChatSender, ControlAction},
    remote_chat::{
        AssignedSend, Exchange, ExchangePage, Report, SendOutcome, SendRequest, SendResult, VERSION,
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

mod broker;
mod store;
pub(super) const PATH: &str = "/api/server-membership/chat-exchange";
const BATCH: usize = 6;
const MAX_SENDERS: usize = 64;
const MAX_OUTBOX: usize = 64;
const MAX_HISTORY: usize = 256;
const MAX_REPORTS: usize = 1024;
const WIRE_BYTES: usize = 1024 * 1024;
const FRESH: Duration = Duration::from_secs(4);
const TICK: Duration = Duration::from_secs(1);

pub(super) struct Network {
    broker: Mutex<broker::Broker>,
    node: Mutex<Node>,
    epoch: String,
    store: store::Store,
}

impl Network {
    pub fn new(path: PathBuf) -> Self {
        Self {
            broker: Default::default(),
            node: Default::default(),
            epoch: acheflow_media_api::workspace::new_token(),
            store: store::Store::new(path),
        }
    }
}

#[derive(Default)]
struct Node {
    workspace: String,
    directory: Option<(Instant, Vec<ChatSender>)>,
    history: VecDeque<OriginEntry>,
    next_outgoing: usize,
    awaiting: BTreeMap<String, Awaiting>,
    reports: VecDeque<Report>,
}

struct Awaiting {
    instruction: String,
    coordinator_id: String,
    node_epoch: String,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct OriginEntry {
    send: SendRequest,
    expires_at_ms: u64,
    outcome: Option<SendOutcome>,
}

fn history(store: &store::Store, workspace: &str) -> Result<VecDeque<OriginEntry>, Error> {
    let entries: VecDeque<OriginEntry> = store.load(workspace, "origin")?;
    let mut ids = BTreeSet::new();
    if entries.len() > MAX_HISTORY
        || entries
            .iter()
            .any(|entry| !ids.insert(&entry.send.request_id))
    {
        return Err(store::unavailable());
    }
    Ok(entries)
}

fn switch_workspace(node: &mut Node, store: &store::Store, workspace: &str) -> Result<(), Error> {
    if node.workspace != workspace {
        let reports: VecDeque<Report> = store.load(workspace, "reports")?;
        if reports.len() > MAX_REPORTS {
            return Err(store::unavailable());
        }
        *node = Node {
            workspace: workspace.into(),
            history: history(store, workspace)?,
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
    tokio::task::spawn_blocking(move || exchange(&access, Some(&token), request))
        .await
        .map_err(|_| store::unavailable())?
        .map(Json)
}

fn valid_target(target: &str) -> bool {
    target
        .split_once(':')
        .is_some_and(|(provider, channel)| valid_provider_id(provider) && valid_id(channel, 128))
}

fn exchange(
    access: &Access,
    token: Option<&str>,
    request: Exchange,
) -> Result<ExchangePage, Error> {
    let (actor, roster) = access.registry.chat_routing_roster(token, &request.workspace_id)?;
    if request.version != VERSION {
        return Err(Error(426, "Unsupported remote chat protocol."));
    }
    let valid_ref = |sender: &acheflow_media_api::control::ChatSenderRef| {
        valid_id(&sender.client_id, 128)
            && sender.generation > 0
            && valid_id(&sender.connection_id, 128)
    };
    if !valid_id(&request.node_epoch, 64)
        || request.senders.len() > MAX_SENDERS
        || request.outgoing.len() > BATCH
        || request.reports.len() > BATCH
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
        || request.outgoing.iter().any(|send| {
            !valid_id(&send.request_id, 160)
                || !valid_target(&send.target)
                || !valid_ref(&send.sender)
                || send.text.trim().is_empty()
                || send.text.len() > 8192
                || send.sender.route.as_ref().is_none_or(|route| {
                    route.server_id == actor
                        || !valid_id(&route.server_id, 32)
                        || !valid_id(&route.coordinator_id, 32)
                        || !valid_id(&route.coordinator_epoch, 64)
                        || !valid_id(&route.node_epoch, 64)
                })
        })
        || request.reports.iter().any(|report| {
            !valid_id(&report.id, 64)
                || !valid_id(&report.coordinator_id, 32)
                || !valid_id(&report.node_epoch, 64)
                || matches!(&report.outcome,
                    SendOutcome::Sent { external_id: Some(id) } if !valid_id(id, 256)
                )
        })
    {
        return Err(Error(400, "Invalid remote chat exchange."));
    }
    let active = access.host.runtime.workspace.read().unwrap();
    let workspace = active
        .as_ref()
        .filter(|workspace| workspace.id == request.workspace_id)
        .ok_or(Error(409, "Project is not active on the coordinator."))?;
    access.remote_chat.broker.lock().unwrap().exchange_durable(
        &access.remote_chat.store,
        &actor,
        &roster,
        request,
        &workspace.executor_rules,
        now(),
    )
}

fn coordinator(access: &Access) -> Option<String> {
    match access.registry.upstream() {
        Some(upstream) if !upstream.revoked => upstream.roster.map(|roster| roster.coordinator_id),
        Some(_) => None,
        None => Some(access.server_id()),
    }
}

fn in_scope(send: &SendRequest, coordinator: Option<&str>) -> bool {
    send.sender
        .route
        .as_ref()
        .is_some_and(|route| Some(route.coordinator_id.as_str()) == coordinator)
}

pub(super) fn directory(access: &Access, workspace: &str) -> Vec<ChatSender> {
    let coordinator = coordinator(access);
    let node = access.remote_chat.node.lock().unwrap();
    node.directory
        .as_ref()
        .filter(|(until, _)| node.workspace == workspace && *until > Instant::now())
        .map_or_else(Vec::new, |(_, senders)| {
            senders
                .iter()
                .filter(|sender| {
                    sender.sender.route.as_ref().is_some_and(|route| {
                        Some(route.coordinator_id.as_str()) == coordinator.as_deref()
                            && access.registry.remote_target_matches_workspace(&route.server_id, workspace)
                    })
                })
                .cloned()
                .collect()
        })
}

pub(super) fn queue(access: &Access, workspace: &str, send: SendRequest) -> Result<bool, String> {
    let coordinator = coordinator(access);
    let target_matches = send.sender.route.as_ref().is_some_and(|route| {
        access.registry.remote_target_matches_workspace(&route.server_id, workspace)
    });
    let mut node = access.remote_chat.node.lock().unwrap();
    let store = &access.remote_chat.store;
    switch_workspace(&mut node, store, workspace).map_err(|error| error.1.to_owned())?;
    if let Some(entry) = node
        .history
        .iter()
        .find(|entry| entry.send.request_id == send.request_id)
    {
        return if entry.send == send {
            Ok(false)
        } else {
            Err("conflict: request id reused with different arguments".into())
        };
    }
    if !target_matches || !in_scope(&send, coordinator.as_deref())
        || !node.directory.as_ref().is_some_and(|(until, senders)| {
            *until > Instant::now()
                && senders
                    .iter()
                    .any(|sender| sender.target == send.target && sender.sender == send.sender)
        })
    {
        return Err("unavailable: selected remote sender is no longer available".into());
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
    next.push_back(OriginEntry {
        send,
        expires_at_ms: now().saturating_add(broker::COMMAND_MS + 5_000),
        outcome: None,
    });
    store
        .save(workspace, "origin", &next)
        .map_err(|error| error.1.to_owned())?;
    node.history = next;
    Ok(true)
}

pub(super) fn restore(
    access: &Access,
    workspace: &str,
    interaction: &mut acheflow_control::interaction::Interaction,
) {
    let Ok(entries) = history(&access.remote_chat.store, workspace) else {
        return;
    };
    for entry in entries {
        let timestamp = entry
            .send
            .request_id
            .split_once(':')
            .and_then(|(time, _)| time.parse().ok())
            .unwrap_or_default();
        if interaction
            .begin_send(
                &entry.send.request_id,
                &entry.send.text,
                std::slice::from_ref(&entry.send.target),
                timestamp,
            )
            .is_ok()
            && let Some(outcome) = entry.outcome
        {
            apply_outcome(interaction, &entry.send, outcome);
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
        .map(|workspace| workspace.id.clone());
    let Some(workspace) = workspace else {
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
    if let Some(upstream) = &upstream
        && !access.registry.coordinator_matches_workspace(&upstream.token, &workspace)
    {
        let mut node = access.remote_chat.node.lock().unwrap();
        node.directory = None;
        return;
    }
    let coordinator_id = match &upstream {
        Some(upstream) if !upstream.revoked => upstream
            .roster
            .as_ref()
            .map(|roster| roster.coordinator_id.clone()),
        Some(_) => None,
        None => Some(access.server_id()),
    };
    let request = {
        let mut node = access.remote_chat.node.lock().unwrap();
        if switch_workspace(&mut node, &access.remote_chat.store, &workspace).is_err() {
            return;
        }
        collect_reports(access, &workspace, &mut node, now());
        let pending: Vec<_> = node
            .history
            .iter()
            .filter(|entry| {
                entry.outcome.is_none() && in_scope(&entry.send, coordinator_id.as_deref())
            })
            .collect();
        let count = pending.len().min(BATCH);
        let start = if pending.is_empty() {
            0
        } else {
            node.next_outgoing % pending.len()
        };
        let outgoing = pending
            .iter()
            .cycle()
            .skip(start)
            .take(count)
            .map(|entry| entry.send.clone())
            .collect();
        node.next_outgoing = start + count;
        Exchange {
            version: VERSION,
            workspace_id: workspace.clone(),
            node_epoch: access.remote_chat.epoch.clone(),
            senders: crate::client_bridge::chat_senders(&executors)
                .into_iter()
                .take(MAX_SENDERS)
                .collect(),
            outgoing,
            reports: node
                .reports
                .iter()
                .filter(|report| Some(report.coordinator_id.as_str()) == coordinator_id.as_deref())
                .take(BATCH)
                .cloned()
                .collect(),
        }
    };
    let submitted: BTreeSet<_> = request
        .outgoing
        .iter()
        .map(|send| send.request_id.clone())
        .collect();
    let reports: BTreeSet<_> = request
        .reports
        .iter()
        .map(|report| report.id.clone())
        .collect();
    let started = Instant::now();
    let result = match &upstream {
        Some(upstream) if !upstream.revoked && upstream.roster.is_some() => {
            forward(access, &upstream.endpoint, &upstream.token, request).await
        }
        Some(_) => Err(Error(503, "Remote chat coordinator is unavailable.")),
        None => exchange(access, None, request),
    };
    if !access.host.owns(&workspace) {
        return;
    }
    let mut page = result.ok().filter(|page| page.workspace_id == workspace);
    let completed = {
        let mut node = access.remote_chat.node.lock().unwrap();
        if node.workspace != workspace {
            return;
        }
        let mut results = BTreeMap::new();
        if let Some(page) = &mut page {
            node.directory = Some((started + FRESH, std::mem::take(&mut page.senders)));
            if !reports.is_empty() {
                let mut next = node.reports.clone();
                next.retain(|report| {
                    Some(report.coordinator_id.as_str()) != coordinator_id.as_deref()
                        || !reports.contains(&report.id)
                });
                if access
                    .remote_chat
                    .store
                    .save(&workspace, "reports", &next)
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
        for (index, entry) in node.history.iter().enumerate().filter(|(_, entry)| {
            entry.outcome.is_none()
                && (submitted.contains(&entry.send.request_id)
                    || !in_scope(&entry.send, coordinator_id.as_deref()))
        }) {
            let outcome = results
                .remove(&entry.send.request_id)
                .or_else(|| (entry.expires_at_ms <= current).then_some(SendOutcome::Unknown {}));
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
                .save(&workspace, "origin", &next)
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
        record(access, &workspace, &send, outcome);
    }
    let Some(page) = page else {
        return;
    };
    for assigned in page.take {
        accept(
            access,
            &workspace,
            upstream.as_ref().map(|upstream| upstream.token.as_str()),
            assigned,
        )
        .await;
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
            outcome,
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
    store.save(&node.workspace, "reports", &next)?;
    node.reports = next;
    Ok(())
}

async fn accept(access: &Access, workspace: &str, token: Option<&str>, assigned: AssignedSend) {
    if assigned.workspace_id != workspace {
        return;
    }
    let host = &access.host;
    let _operation = access.membership_link.operation.lock().await;
    let _command = host.command_lock.lock().await;
    let _control = host.runtime.control.lock().await;
    let now = now();
    let send = assigned.send;
    let Some(route) = &send.sender.route else {
        return;
    };
    let current_link = coordinator(access).as_deref() == Some(route.coordinator_id.as_str())
        && match (token, access.registry.upstream()) {
            (None, None) => true,
            (Some(token), Some(_)) => {
                access.registry.coordinator_matches_workspace(token, workspace)
                    && access.registry.remote_target_matches_workspace(&route.coordinator_id, workspace)
            }
            _ => false,
        };
    let result = if current_link
        && host.owns(workspace)
        && now < assigned.expires_at_ms
        && route.server_id == access.server_id()
        && route.node_epoch == access.remote_chat.epoch
    {
        let snapshot = host.snapshot(0, 0);
        snapshot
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
                    workspace_id: workspace.into(),
                    request_id: format!("{now}:peer-{}", assigned.id),
                    expected_revision: snapshot.revision,
                    action: ControlAction::SendChatAs {
                        target: send.target,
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
                    Some(assigned.expires_at_ms),
                )
                .ok()
            })
    } else {
        None
    };
    let mut node = access.remote_chat.node.lock().unwrap();
    if let Some(instruction) = result {
        node.awaiting.insert(
            assigned.id,
            Awaiting {
                instruction: instruction.id,
                coordinator_id: route.coordinator_id.clone(),
                node_epoch: route.node_epoch.clone(),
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
                outcome: SendOutcome::Rejected {},
            }],
        );
    }
}

fn record(access: &Access, workspace: &str, send: &SendRequest, outcome: SendOutcome) {
    let mut state = access.host.services.lock().unwrap();
    if state.owner.as_deref() == Some(workspace) {
        apply_outcome(&mut state.interaction, send, outcome);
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
