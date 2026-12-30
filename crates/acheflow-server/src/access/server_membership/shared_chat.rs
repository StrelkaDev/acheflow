use super::*;
use acheflow_media_api::{
    peer_messages::{
        CHAT_TOPICS, ChatDelivery, PROTOCOL_VERSION, PeerBatch, PeerCursor, PeerMessage,
        PeerSubscription, PeerSubscriptionPage, chat_topic,
    },
    server_membership::{
        ChatHistoryPage, ChatHistoryQuery, SHARED_CHAT_BATCH, SharedChatCursor, SharedChatEvent,
        SharedChatItem, SharedChatPage, SharedChatPublish, SharedChatQuery, SharedChatRecord,
    },
};
use axum::extract::Query;
use std::{collections::VecDeque, sync::Mutex};

const PATH: &str = "/api/server-membership/chat-feed";
const PEER_HISTORY: &str = "/api/server-membership/chat-history";
const HISTORY_WIRE_BYTES: usize = 2 * 1024 * 1024;
const WIRE_BYTES: usize = 512 * 1024;
const OUTBOX: usize = 256;
const TICK: Duration = Duration::from_millis(250);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Default)]
pub(super) struct LinkChat {
    outbox: Mutex<VecDeque<Queued>>,
}

struct Queued {
    coordinator: Option<String>,
    workspace: String,
    assignment: ChatCollectorRequest,
    item: SharedChatItem,
}

#[derive(Default)]
struct Follow {
    scope: Option<(String, Option<String>)>,
    cursor: SharedChatCursor,
}

#[derive(Clone, Copy)]
struct RemoteFeed<'a> {
    endpoint: &'a str,
    token: &'a str,
    coordinator_id: &'a str,
}

struct FeedPage {
    cursor: SharedChatCursor,
    records: Vec<SharedChatRecord>,
    more: bool,
}

impl FeedPage {
    fn legacy(cursor: &SharedChatCursor, page: SharedChatPage) -> Self {
        let last = page.records.last().map(|record| record.cursor);
        let after = last.unwrap_or_else(|| {
            if !page.gap && cursor.epoch.as_deref() == Some(&page.epoch) {
                cursor.after
            } else {
                0
            }
        });
        Self {
            cursor: SharedChatCursor {
                epoch: Some(page.epoch),
                after,
            },
            more: page.records.len() == SHARED_CHAT_BATCH,
            records: page.records,
        }
    }
}

pub(super) fn routes() -> Router<Arc<Access>> {
    Router::new()
        .route(PATH, get(feed).post(publish))
        .route(PEER_HISTORY, get(peer_history))
        .route("/api/project-chat-history", get(device_history))
        .layer(DefaultBodyLimit::max(WIRE_BYTES))
}

fn history(
    access: &Access,
    token: Option<&str>,
    query: ChatHistoryQuery,
) -> Result<ChatHistoryPage, Error> {
    let workspace = access.host.runtime.workspace.read().unwrap();
    access
        .registry
        .shared_chat_history(token, workspace.as_ref().map(|w| w.id.as_str()), query)
}

async fn peer_history(
    State(access): State<Arc<Access>>,
    headers: HeaderMap,
    Query(query): Query<ChatHistoryQuery>,
) -> Result<Json<ChatHistoryPage>, Error> {
    let token = bearer(&headers).ok_or(Error(401, "A server credential is required."))?;
    history(&access, Some(token), query).map(Json)
}

async fn device_history(
    State(access): State<Arc<Access>>,
    Extension(grant): Extension<DeviceGrant>,
    Query(query): Query<ChatHistoryQuery>,
) -> Result<Json<ChatHistoryPage>, Error> {
    let workspace = query.workspace_id.clone();
    let matches_workspace = || {
        access
            .host
            .runtime
            .workspace
            .read()
            .unwrap()
            .as_ref()
            .is_some_and(|active| active.id == workspace)
    };
    if !matches_workspace() {
        return Err(Error(409, "Chat workspace is not active on this server."));
    }
    let unavailable = || Error(503, "Shared chat history is unavailable.");
    let page = match access.registry.upstream() {
        None => history(&access, None, query)?,
        Some(upstream)
            if access
                .registry
                .coordinator_matches_workspace(&upstream.token, &workspace) =>
        {
            let response = access
                .membership_link
                .client
                .get(format!("{}{PEER_HISTORY}", upstream.endpoint))
                .bearer_auth(&upstream.token)
                .query(&query)
                .timeout(REQUEST_TIMEOUT)
                .send()
                .await
                .map_err(|_| unavailable())?;
            if !response.status().is_success() {
                return Err(unavailable());
            }
            let page = read_limited_reply(response, HISTORY_WIRE_BYTES).await?;
            if !access
                .registry
                .upstream()
                .is_some_and(|current| !current.revoked && current.token == upstream.token)
            {
                return Err(unavailable());
            }
            page
        }
        Some(_) => return Err(unavailable()),
    };
    if !matches_workspace() {
        return Err(Error(409, "Chat workspace is not active on this server."));
    }
    if !grant
        .current()
        .is_some_and(|principal| principal.allows(P::ChatRead))
    {
        return Err(denied());
    }
    Ok(Json(page))
}

async fn feed(
    State(access): State<Arc<Access>>,
    headers: HeaderMap,
    Query(query): Query<SharedChatQuery>,
) -> Result<Json<SharedChatPage>, Error> {
    let token = bearer(&headers).ok_or(Error(401, "A server credential is required."))?;
    read(&access, Some(token), query).map(Json)
}

async fn publish(
    State(access): State<Arc<Access>>,
    headers: HeaderMap,
    Json(batch): Json<SharedChatPublish>,
) -> Result<StatusCode, Error> {
    let token = bearer(&headers)
        .ok_or(Error(401, "A server credential is required."))?
        .to_owned();
    append_blocking(access, Some(token), batch).await?;
    Ok(StatusCode::NO_CONTENT)
}

fn append(access: &Access, token: Option<&str>, batch: SharedChatPublish) -> Result<(), Error> {
    let workspace = access.host.runtime.workspace.read().unwrap();
    access
        .registry
        .publish_shared_chat(token, workspace.as_ref().map(|w| w.id.as_str()), batch)
}

async fn append_blocking(
    access: Arc<Access>,
    token: Option<String>,
    batch: SharedChatPublish,
) -> Result<(), Error> {
    tokio::task::spawn_blocking(move || append(&access, token.as_deref(), batch))
        .await
        .map_err(|_| Error(503, "Shared chat history is unavailable."))?
}

fn read(
    access: &Access,
    token: Option<&str>,
    query: SharedChatQuery,
) -> Result<SharedChatPage, Error> {
    let workspace = access.host.runtime.workspace.read().unwrap();
    access
        .registry
        .shared_chat_page(token, workspace.as_ref().map(|w| w.id.as_str()), query)
}

pub(in crate::access) fn share_chat(
    access: &Access,
    workspace_id: &str,
    assignment: &ChatCollectorRequest,
    event: SharedChatEvent,
) {
    let item = SharedChatItem {
        id: acheflow_media_api::workspace::new_token(),
        occurred_at_ms: Some(now()),
        event,
    };
    let coordinator = match access.registry.upstream() {
        None => None,
        Some(upstream) if !upstream.revoked => {
            let Some(roster) = upstream.roster else {
                return;
            };
            Some(roster.coordinator_id)
        }
        Some(_) => return,
    };
    let mut outbox = access.membership_link.chat.outbox.lock().unwrap();
    if outbox.len() >= OUTBOX {
        outbox.pop_front();
    }
    outbox.push_back(Queued {
        coordinator,
        workspace: workspace_id.into(),
        assignment: assignment.clone(),
        item,
    });
}

async fn flush(
    access: &Arc<Access>,
    coordinator: Option<&str>,
    workspace: &str,
    remote: Option<(&str, &str)>,
) {
    let link = &access.membership_link;
    for _ in 0..4 {
        let batch = {
            let mut outbox = link.chat.outbox.lock().unwrap();
            outbox.retain(|entry| {
                entry.coordinator.as_deref() == coordinator && entry.workspace == workspace
            });
            let Some(first) = outbox.front() else { return };
            SharedChatPublish {
                workspace_id: workspace.into(),
                assignment: first.assignment.clone(),
                items: outbox
                    .iter()
                    .take_while(|entry| entry.assignment == first.assignment)
                    .take(SHARED_CHAT_BATCH)
                    .map(|entry| entry.item.clone())
                    .collect(),
            }
        };
        let last = batch.items.last().unwrap().id.clone();
        let status = match remote {
            Some((endpoint, token)) => {
                let Ok(messages) = batch
                    .items
                    .iter()
                    .map(|item| PeerMessage::chat(&batch.assignment, item))
                    .collect::<Result<Vec<_>, _>>()
                else {
                    return;
                };
                let envelope = PeerBatch {
                    version: PROTOCOL_VERSION,
                    workspace_id: batch.workspace_id.clone(),
                    messages,
                };
                crate::access::peer_messages::send(
                    access,
                    endpoint,
                    token,
                    &envelope,
                    PATH,
                    Some(&batch),
                )
                .await
                .map(|(status, _)| status)
            }
            None => Some(match append_blocking(access.clone(), None, batch).await {
                Ok(()) => StatusCode::NO_CONTENT,
                Err(error) => StatusCode::from_u16(error.status())
                    .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            }),
        };
        // A transport failure may have happened after the coordinator stored the batch.
        // Retry the same item IDs. Rejected generations are discarded.
        if !status.is_some_and(|status| {
            status.is_success()
                || status.is_client_error() && status != StatusCode::TOO_MANY_REQUESTS
        }) {
            return;
        }
        let mut outbox = link.chat.outbox.lock().unwrap();
        if let Some(index) = outbox.iter().position(|entry| entry.item.id == last) {
            outbox.drain(..=index);
        }
    }
}

async fn follow_feed(
    access: &Access,
    workspace: &str,
    remote: Option<RemoteFeed<'_>>,
    following: &mut Follow,
) {
    for _ in 0..4 {
        let result = match remote {
            Some(remote) => fetch(access, remote, workspace, &following.cursor).await,
            None => read(access, None, legacy_query(workspace, &following.cursor))
                .map(|page| FeedPage::legacy(&following.cursor, page)),
        };
        let Ok(page) = result else { return };
        if let Some(remote) = remote
            && !access
                .registry
                .upstream()
                .is_some_and(|upstream| !upstream.revoked && upstream.token == remote.token)
        {
            return;
        }
        if !access.host.mirror_shared_chat(
            workspace,
            page.cursor.epoch.as_deref().unwrap_or_default(),
            &page.records,
        ) {
            return;
        }
        following.cursor = page.cursor;
        if !page.more {
            return;
        }
    }
}

async fn fetch(
    access: &Access,
    remote: RemoteFeed<'_>,
    workspace: &str,
    cursor: &SharedChatCursor,
) -> Result<FeedPage, Error> {
    let topics = CHAT_TOPICS.map(str::to_owned).to_vec();
    let request = PeerSubscription {
        project_id: None,
        version: PROTOCOL_VERSION,
        workspace_id: workspace.into(),
        topics: topics.clone(),
        cursor: cursor.epoch.as_ref().map(|_| PeerCursor {
            project_id: None,
            coordinator_id: remote.coordinator_id.into(),
            workspace_id: workspace.into(),
            topics,
            chat: cursor.clone(),
            project_after: 0,
            team_after: 0,
        }),
    };
    let response = access
        .membership_link
        .client
        .post(format!(
            "{}{}",
            remote.endpoint,
            crate::access::peer_subscriptions::PATH
        ))
        .header("x-acheflow-request", "1")
        .timeout(REQUEST_TIMEOUT)
        .bearer_auth(remote.token)
        .json(&request)
        .send()
        .await
        .map_err(|_| offline())?;
    if matches!(
        response.status(),
        StatusCode::NOT_FOUND
            | StatusCode::METHOD_NOT_ALLOWED
            | StatusCode::UNAUTHORIZED
            | StatusCode::UPGRADE_REQUIRED
    ) {
        let response = access
            .membership_link
            .client
            .get(format!("{}{PATH}", remote.endpoint))
            .timeout(REQUEST_TIMEOUT)
            .bearer_auth(remote.token)
            .query(&legacy_query(workspace, cursor))
            .send()
            .await
            .map_err(|_| offline())?;
        if !response.status().is_success() {
            return Err(offline());
        }
        return Ok(FeedPage::legacy(
            cursor,
            read_limited_reply(response, WIRE_BYTES).await?,
        ));
    }
    if !response.status().is_success() {
        return Err(offline());
    }
    let page: PeerSubscriptionPage = read_limited_reply(response, WIRE_BYTES).await?;
    if page.cursor.coordinator_id != remote.coordinator_id
        || page.cursor.project_id.is_some()
        || page.cursor.workspace_id != workspace
        || page.cursor.topics != request.topics
    {
        return Err(offline());
    }
    let records = page
        .deliveries
        .into_iter()
        .map(|delivery| {
            let payload: ChatDelivery =
                serde_json::from_value(delivery.message.payload).map_err(|_| offline())?;
            if chat_topic(&payload.event) != delivery.message.topic {
                return Err(offline());
            }
            Ok(SharedChatRecord {
                cursor: delivery.position,
                provider: payload.provider,
                channel_id: payload.channel_id,
                occurred_at_ms: Some(delivery.message.occurred_at_ms),
                event: payload.event,
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(FeedPage {
        cursor: page.cursor.chat,
        records,
        more: page.more,
    })
}

fn legacy_query(workspace: &str, cursor: &SharedChatCursor) -> SharedChatQuery {
    SharedChatQuery {
        workspace_id: workspace.into(),
        epoch: cursor.epoch.clone(),
        after: cursor.after,
    }
}

async fn sync_once(access: &Arc<Access>, following: &mut Follow) {
    let workspace = access
        .host
        .runtime
        .workspace
        .read()
        .unwrap()
        .as_ref()
        .map(|w| w.id.clone());
    let Some(workspace) = workspace else {
        *following = Follow::default();
        access.membership_link.chat.outbox.lock().unwrap().clear();
        return;
    };
    let upstream = access.registry.upstream();
    let coordinator = match &upstream {
        Some(upstream) => match &upstream.roster {
            Some(roster) if !upstream.revoked => Some(roster.coordinator_id.clone()),
            _ => {
                *following = Follow::default();
                access.membership_link.chat.outbox.lock().unwrap().clear();
                return;
            }
        },
        None => None,
    };
    let scope = (workspace.clone(), coordinator.clone());
    if following.scope.as_ref() != Some(&scope) {
        following.scope = Some(scope);
        following.cursor = SharedChatCursor::default();
    }
    if let (Some(upstream), Some(coordinator)) = (upstream, coordinator) {
        if !access
            .registry
            .coordinator_matches_workspace(&upstream.token, &workspace)
        {
            return;
        }
        tokio::join!(
            flush(
                access,
                Some(&coordinator),
                &workspace,
                Some((&upstream.endpoint, &upstream.token))
            ),
            follow_feed(
                access,
                &workspace,
                Some(RemoteFeed {
                    endpoint: &upstream.endpoint,
                    token: &upstream.token,
                    coordinator_id: &coordinator,
                }),
                following
            ),
        );
    } else {
        flush(access, None, &workspace, None).await;
        follow_feed(access, &workspace, None, following).await;
    }
}

pub(in crate::access) async fn sync_shared_chat(access: Arc<Access>, shutdown: crate::Shutdown) {
    let mut ticks = tokio::time::interval(TICK);
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut following = Follow::default();
    loop {
        tokio::select! {
            _ = shutdown.cancelled() => return,
            _ = ticks.tick() => {}
        }
        tokio::select! {
            _ = shutdown.cancelled() => return,
            _ = sync_once(&access, &mut following) => {}
        }
    }
}
