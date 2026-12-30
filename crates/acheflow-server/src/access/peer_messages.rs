use super::{server_membership::bearer, *};
use acheflow_extension_api::integration::valid_id;
use acheflow_media_api::{
    peer_messages::{
        ANCHOR_CHAT_COMMANDS, ANCHOR_PROJECT_EVENTS, ANCHOR_TEAM_CHAT, CHAT_CLEAR, CHAT_DELETE,
        CHAT_MESSAGE, CLIENT_EXECUTION, ChatPayload, DONATION, DONATION_CORRECTION, INTERACTION,
        INTERACTION_REQUESTED, LIVE_FORMAT, MAX_MESSAGES, MessageSupport, POLL, PROTOCOL_VERSION,
        PeerBatch, PeerReceipt, ProjectPayload, RELAY_ROUTE, TEAM_CHAT, chat_topic, project_topic,
    },
    project_events::{EventBatch, EventInput},
    server_membership::{SHARED_CHAT_BATCH, SharedChatItem, SharedChatPublish},
};
use axum::extract::DefaultBodyLimit;
use serde::Serialize;
use std::time::Duration;

pub(super) const PATH: &str = "/api/server-membership/messages";
const WIRE_BYTES: usize = 2 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Clone, Copy)]
pub(super) enum Handler {
    Project,
    Chat,
}

const HANDLERS: [(&str, Handler); 12] = [
    (CHAT_CLEAR, Handler::Chat),
    (CHAT_DELETE, Handler::Chat),
    (CHAT_MESSAGE, Handler::Chat),
    (DONATION, Handler::Project),
    (DONATION_CORRECTION, Handler::Project),
    (INTERACTION, Handler::Project),
    (INTERACTION_REQUESTED, Handler::Project),
    (CLIENT_EXECUTION, Handler::Project),
    (LIVE_FORMAT, Handler::Project),
    (RELAY_ROUTE, Handler::Project),
    (POLL, Handler::Project),
    (TEAM_CHAT, Handler::Project),
];

pub(super) fn support() -> MessageSupport {
    MessageSupport {
        versions: vec![PROTOCOL_VERSION],
        topics: HANDLERS
            .iter()
            .map(|(topic, _)| (*topic).into())
            .chain([
                ANCHOR_TEAM_CHAT.into(),
                ANCHOR_PROJECT_EVENTS.into(),
                ANCHOR_CHAT_COMMANDS.into(),
            ])
            .collect(),
    }
}

pub(super) fn handler(topic: &str) -> Option<Handler> {
    HANDLERS
        .iter()
        .find(|(name, _)| *name == topic)
        .map(|(_, handler)| *handler)
}

enum Delivery {
    Project(EventBatch),
    Chat(SharedChatPublish),
}

impl Delivery {
    fn len(&self) -> usize {
        match self {
            Self::Project(batch) => batch.events.len(),
            Self::Chat(batch) => batch.items.len(),
        }
    }
}

pub(super) fn routes() -> Router<Arc<Access>> {
    Router::new()
        .route(PATH, post(receive))
        .layer(DefaultBodyLimit::max(WIRE_BYTES))
}

async fn receive(
    State(access): State<Arc<Access>>,
    headers: HeaderMap,
    Json(batch): Json<PeerBatch>,
) -> Result<Json<PeerReceipt>, Error> {
    let token = bearer(&headers)
        .ok_or(Error(401, "A server credential is required."))?
        .to_owned();
    tokio::task::spawn_blocking(move || dispatch(&access, &token, batch))
        .await
        .map_err(|_| Error(503, "Peer message delivery is unavailable."))?
        .map(Json)
}

fn dispatch(access: &Access, token: &str, batch: PeerBatch) -> Result<PeerReceipt, Error> {
    access
        .registry
        .authorize_peer_project(token, &batch.workspace_id)?;
    if batch.version != PROTOCOL_VERSION {
        return Err(Error(426, "Unsupported server message protocol version."));
    }
    let workspace = access.host.runtime.workspace.read().unwrap();
    let active = workspace.as_ref().map(|workspace| workspace.id.as_str());
    if active != Some(batch.workspace_id.as_str()) {
        return Err(Error(409, "Project is not active on the coordinator."));
    }
    let (deliveries, mut receipt) = decode(batch)?;
    for delivery in deliveries {
        let count = delivery.len();
        let result = match delivery {
            Delivery::Project(batch) => {
                access
                    .registry
                    .append_project_events(Some(token), workspace.as_ref(), batch)
            }
            Delivery::Chat(batch) => {
                access
                    .registry
                    .publish_shared_chat(Some(token), active, batch)
            }
        };
        match result {
            Ok(()) => receipt.accepted += count,
            Err(error) if matches!(error.status(), 400 | 409) => receipt.rejected += count,
            Err(error) => return Err(error),
        }
    }
    Ok(receipt)
}

fn decode(batch: PeerBatch) -> Result<(Vec<Delivery>, PeerReceipt), Error> {
    let invalid = || Error(400, "Invalid peer message.");
    if batch.messages.is_empty() || batch.messages.len() > MAX_MESSAGES {
        return Err(invalid());
    }
    let mut deliveries = Vec::new();
    let mut receipt = PeerReceipt::default();
    for message in batch.messages {
        if !valid_id(&message.id, 128) || !valid_id(&message.topic, 96) {
            return Err(invalid());
        }
        match handler(&message.topic) {
            Some(Handler::Project) => {
                let payload: ProjectPayload =
                    serde_json::from_value(message.payload).map_err(|_| invalid())?;
                if message.topic != project_topic(&payload.event) {
                    return Err(invalid());
                }
                let event = EventInput {
                    project_id: payload.project_id,
                    source: payload.source,
                    occurred_at_ms: message.occurred_at_ms,
                    event: payload.event,
                };
                registry::project_events::validate_input(&event)?;
                match deliveries.last_mut() {
                    Some(Delivery::Project(current))
                        if current
                            .events
                            .last()
                            .is_some_and(|input| input.project_id == event.project_id) =>
                    {
                        current.events.push(event)
                    }
                    _ => deliveries.push(Delivery::Project(EventBatch {
                        workspace_id: batch.workspace_id.clone(),
                        events: vec![event],
                    })),
                }
            }
            Some(Handler::Chat) => {
                let payload: ChatPayload =
                    serde_json::from_value(message.payload).map_err(|_| invalid())?;
                if message.topic != chat_topic(&payload.event) {
                    return Err(invalid());
                }
                let item = SharedChatItem {
                    id: message.id,
                    occurred_at_ms: Some(message.occurred_at_ms),
                    event: payload.event,
                };
                match deliveries.last_mut() {
                    Some(Delivery::Chat(current))
                        if current.assignment == payload.assignment
                            && current.items.len() < SHARED_CHAT_BATCH =>
                    {
                        current.items.push(item)
                    }
                    _ => deliveries.push(Delivery::Chat(SharedChatPublish {
                        workspace_id: batch.workspace_id.clone(),
                        assignment: payload.assignment,
                        items: vec![item],
                    })),
                }
            }
            None => receipt.unsupported += 1,
        }
    }
    Ok((deliveries, receipt))
}

pub(super) async fn send<T: Serialize>(
    access: &Access,
    endpoint: &str,
    token: &str,
    batch: &PeerBatch,
    legacy_path: &str,
    legacy_batch: Option<&T>,
) -> Option<(StatusCode, bool)> {
    if !access
        .registry
        .coordinator_matches_workspace(token, &batch.workspace_id)
    {
        return None;
    }
    let request = |path| {
        access
            .membership_link
            .client
            .post(format!("{endpoint}{path}"))
            .timeout(TIMEOUT)
            .header("x-acheflow-request", "1")
            .bearer_auth(token)
    };
    let response = request(PATH).json(batch).send().await.ok()?;
    let status = response.status();
    if matches!(
        status,
        StatusCode::NOT_FOUND
            | StatusCode::METHOD_NOT_ALLOWED
            | StatusCode::UNAUTHORIZED
            | StatusCode::UPGRADE_REQUIRED
    ) {
        // An older server may interpret the unknown route as requiring a device session.
        let Some(legacy_batch) = legacy_batch else {
            return Some((
                StatusCode::UNPROCESSABLE_ENTITY,
                status != StatusCode::UNAUTHORIZED,
            ));
        };
        return request(legacy_path)
            .json(legacy_batch)
            .send()
            .await
            .ok()
            .map(|response| (response.status(), response.status().is_success()));
    }
    let acknowledged = status.is_success()
        && super::server_membership::read_limited_reply::<PeerReceipt>(response, 4096)
            .await
            .is_ok_and(|receipt| {
                receipt.rejected == 0
                    && receipt.accepted.checked_add(receipt.unsupported)
                        == Some(batch.messages.len())
            });
    Some((status, acknowledged))
}
