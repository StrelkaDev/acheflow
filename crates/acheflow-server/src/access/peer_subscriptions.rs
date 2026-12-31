use super::{
    peer_messages::{Handler, handler},
    server_membership::bearer,
    *,
};
use acheflow_extension_api::integration::valid_id;
use acheflow_media_api::{
    peer_messages::{
        ChatDelivery, PROTOCOL_VERSION, PeerCursor, PeerDelivery, PeerMessage, PeerSubscription,
        PeerSubscriptionPage, TEAM_CHAT, chat_topic, project_topic,
    },
    project_events::EventQuery,
    server_membership::{SHARED_CHAT_BATCH, SharedChatCursor, SharedChatQuery},
};
use axum::extract::DefaultBodyLimit;

pub(super) const PATH: &str = "/api/server-membership/subscriptions";
const TOPIC_LIMIT: usize = 32;

pub(super) fn routes() -> Router<Arc<Access>> {
    Router::new()
        .route(PATH, post(subscribe))
        .layer(DefaultBodyLimit::max(16 * 1024))
}

async fn subscribe(
    State(access): State<Arc<Access>>,
    headers: HeaderMap,
    Json(subscription): Json<PeerSubscription>,
) -> Result<Json<PeerSubscriptionPage>, Error> {
    let token = bearer(&headers)
        .ok_or(Error(401, "A server credential is required."))?
        .to_owned();
    tokio::task::spawn_blocking(move || page(&access, &token, subscription))
        .await
        .map_err(|_| Error(503, "Peer subscription is unavailable."))?
        .map(Json)
}

fn page(
    access: &Access,
    token: &str,
    mut subscription: PeerSubscription,
) -> Result<PeerSubscriptionPage, Error> {
    access
        .registry
        .authorize_peer_project(token, &subscription.workspace_id)?;
    if subscription.version != PROTOCOL_VERSION {
        return Err(Error(426, "Unsupported server message protocol version."));
    }
    if subscription.topics.is_empty()
        || subscription.topics.len() > TOPIC_LIMIT
        || subscription.topics.iter().any(|topic| !valid_id(topic, 96))
    {
        return Err(Error(400, "Invalid subscription topics."));
    }
    subscription.topics.sort_unstable();
    subscription.topics.dedup();
    let workspace = access.host.runtime.workspace.read().unwrap();
    let active = workspace.as_ref().map(|workspace| workspace.id.as_str());
    if active != Some(subscription.workspace_id.as_str()) {
        return Err(Error(409, "Project is not active on the coordinator."));
    }
    let coordinator_id = access.server_id();
    let cursor = match subscription.cursor {
        Some(cursor)
            if cursor.coordinator_id == coordinator_id
                && cursor.workspace_id == subscription.workspace_id
                && cursor.project_id == subscription.project_id
                && cursor.topics == subscription.topics =>
        {
            cursor
        }
        Some(_) => return Err(Error(409, "Cursor belongs to another subscription.")),
        None => PeerCursor {
            project_id: subscription.project_id,
            coordinator_id,
            workspace_id: subscription.workspace_id,
            topics: subscription.topics,
            chat: SharedChatCursor::default(),
            project_after: 0,
            team_after: 0,
        },
    };
    let mut result = PeerSubscriptionPage {
        cursor,
        deliveries: Vec::new(),
        unsupported: Vec::new(),
        more: false,
        chat_gap: false,
        project_gap: false,
        team_gap: false,
    };
    let mut chat = false;
    let mut project = false;
    for topic in &result.cursor.topics {
        match handler(topic) {
            Some(Handler::Chat) => chat = true,
            Some(Handler::Project) => project = true,
            None => result.unsupported.push(topic.clone()),
        }
    }
    if chat {
        if !access
            .host
            .runtime
            .services
            .ready(acheflow_media_api::server::MODERATION)
        {
            return Err(Error(403, "Moderation unavailable."));
        }
        read_chat(access, token, active, &mut result)?;
    }
    if project {
        let scoped =
            result.cursor.topics.iter().any(|topic| {
                topic != TEAM_CHAT && matches!(handler(topic), Some(Handler::Project))
            });
        if scoped && result.cursor.project_id.as_ref() != workspace.as_ref().map(|w| &w.project_id)
        {
            return Err(Error(409, "Project is not active on the coordinator."));
        }
        if scoped {
            read_project(access, token, workspace.as_ref(), true, &mut result)?;
        }
        if selected(&result, TEAM_CHAT) {
            read_project(access, token, workspace.as_ref(), false, &mut result)?;
        }
    }
    Ok(result)
}

fn read_chat(
    access: &Access,
    token: &str,
    active: Option<&str>,
    result: &mut PeerSubscriptionPage,
) -> Result<(), Error> {
    let page = access.registry.shared_chat_page(
        Some(token),
        active,
        SharedChatQuery {
            workspace_id: result.cursor.workspace_id.clone(),
            epoch: result.cursor.chat.epoch.clone(),
            after: result.cursor.chat.after,
        },
    )?;
    result.chat_gap = page.gap;
    result.more |= page.records.len() == SHARED_CHAT_BATCH;
    if result.cursor.chat.epoch.as_deref() != Some(&page.epoch) || page.gap {
        result.cursor.chat.after = 0;
        result.cursor.chat.epoch = Some(page.epoch.clone());
    }
    if let Some(record) = page.records.last() {
        result.cursor.chat.after = record.cursor;
    }
    for record in page.records {
        let topic = chat_topic(&record.event);
        if !selected(result, topic) {
            continue;
        }
        let occurred_at_ms = match &record.event {
            acheflow_media_api::server_membership::SharedChatEvent::Message { message } => {
                message.occurred_at_ms
            }
            _ => record.occurred_at_ms.unwrap_or_default(),
        };
        let payload = serde_json::to_value(ChatDelivery {
            provider: record.provider,
            channel_id: record.channel_id,
            event: record.event,
        })
        .map_err(|_| Error(503, "Cannot encode shared chat event."))?;
        result.deliveries.push(PeerDelivery {
            position: record.cursor,
            server_id: None,
            received_at_ms: None,
            message: PeerMessage {
                id: format!("chat:{}:{}", page.epoch, record.cursor),
                topic: topic.into(),
                occurred_at_ms,
                payload,
            },
        });
    }
    Ok(())
}

fn read_project(
    access: &Access,
    token: &str,
    active: Option<&acheflow_media_api::workspace::Workspace>,
    scoped: bool,
    result: &mut PeerSubscriptionPage,
) -> Result<(), Error> {
    let page = access.registry.peer_project_events(
        token,
        active,
        EventQuery {
            project_id: scoped.then(|| result.cursor.project_id.clone()).flatten(),
            workspace_id: result.cursor.workspace_id.clone(),
            kind: (!scoped).then_some(acheflow_media_api::project_events::EventKind::TeamChat),
            after: Some(if scoped {
                result.cursor.project_after
            } else {
                result.cursor.team_after
            }),
            before: None,
        },
        selected(result, TEAM_CHAT),
    )?;
    if scoped {
        result.project_gap = page.gap;
        result.cursor.project_after = page.cursor;
    } else {
        result.team_gap = page.gap;
        result.cursor.team_after = page.cursor;
    }
    result.more |= page.records.len() == registry::project_events::PAGE_LIMIT;
    for record in page.records {
        if !selected(result, project_topic(&record.input.event)) {
            continue;
        }
        let scope = record
            .input
            .project_id
            .as_ref()
            .map_or("team", |id| id.as_str());
        let id = format!("{scope}:{}:{}", result.cursor.coordinator_id, record.cursor);
        let message = PeerMessage::project(id, &record.input)
            .map_err(|_| Error(503, "Cannot encode project event."))?;
        result.deliveries.push(PeerDelivery {
            position: record.cursor,
            server_id: Some(record.server_id),
            received_at_ms: record.received_at_ms,
            message,
        });
    }
    Ok(())
}

fn selected(result: &PeerSubscriptionPage, topic: &str) -> bool {
    result
        .cursor
        .topics
        .binary_search_by(|selected| selected.as_str().cmp(topic))
        .is_ok()
}
