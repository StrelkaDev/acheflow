//! Common carrier for peer reports. Commands keep their own authorization protocol.
use crate::{
    project_events::{EventInput, ProjectEvent},
    server_membership::{ChatCollectorRequest, SharedChatCursor, SharedChatEvent, SharedChatItem},
};
use serde::{Deserialize, Serialize};

pub const PROTOCOL_VERSION: u16 = 1;
pub const MAX_MESSAGES: usize = 12;

pub const DONATION: &str = "project.donation";
pub const DONATION_CORRECTION: &str = "project.donation_correction";
pub const INTERACTION: &str = "project.interaction";
pub const INTERACTION_REQUESTED: &str = "project.interaction_requested";
pub const CLIENT_EXECUTION: &str = "project.client_execution";
pub const LIVE_FORMAT: &str = "project.live_format";
pub const RELAY_ROUTE: &str = "project.relay_route";
pub const POLL: &str = "project.poll";
pub const TEAM_CHAT: &str = "team.chat";
pub const ANCHOR_TEAM_CHAT: &str = "anchor.team_chat";
pub const ANCHOR_PROJECT_EVENTS: &str = "anchor.project_events";
pub const ANCHOR_CHAT_COMMANDS: &str = "anchor.chat_commands";
pub const CHAT_MESSAGE: &str = "chat.message";
pub const CHAT_DELETE: &str = "chat.delete";
pub const CHAT_CLEAR: &str = "chat.clear";
pub const CHAT_TOPICS: [&str; 3] = [CHAT_CLEAR, CHAT_DELETE, CHAT_MESSAGE];

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MessageSupport {
    pub versions: Vec<u16>,
    pub topics: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ServerMessageSupport {
    pub server_id: String,
    pub support: MessageSupport,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<ActiveWorkspace>,
    /// Remaining coordinator-observed freshness, independent of the roster revision.
    pub valid_for_ms: u64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ActiveWorkspace {
    Inactive,
    Active { id: String },
}

impl ActiveWorkspace {
    pub fn matches(&self, workspace_id: &str) -> bool {
        matches!(self, Self::Active { id } if id == workspace_id)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PeerBatch {
    pub version: u16,
    pub workspace_id: String,
    pub messages: Vec<PeerMessage>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PeerMessage {
    pub id: String,
    pub topic: String,
    pub occurred_at_ms: u64,
    pub payload: serde_json::Value,
}

#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerReceipt {
    pub accepted: usize,
    pub unsupported: usize,
    pub rejected: usize,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectPayload {
    pub project_id: Option<crate::server_workspace::ProjectId>,
    pub source: String,
    pub event: ProjectEvent,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatPayload {
    pub assignment: ChatCollectorRequest,
    pub event: SharedChatEvent,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatDelivery {
    pub provider: String,
    pub channel_id: String,
    pub event: SharedChatEvent,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PeerSubscription {
    pub project_id: Option<crate::server_workspace::ProjectId>,
    pub version: u16,
    pub workspace_id: String,
    pub topics: Vec<String>,
    #[serde(default)]
    pub cursor: Option<PeerCursor>,
}

/// One resume value for a subscription. Each journal retains its own ordering.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PeerCursor {
    pub project_id: Option<crate::server_workspace::ProjectId>,
    pub coordinator_id: String,
    pub workspace_id: String,
    pub topics: Vec<String>,
    pub chat: SharedChatCursor,
    pub project_after: u64,
    pub team_after: u64,
}

#[derive(Serialize, Deserialize)]
pub struct PeerDelivery {
    pub position: u64,
    pub message: PeerMessage,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub received_at_ms: Option<u64>,
}

#[derive(Serialize, Deserialize)]
pub struct PeerSubscriptionPage {
    pub cursor: PeerCursor,
    pub deliveries: Vec<PeerDelivery>,
    pub unsupported: Vec<String>,
    pub more: bool,
    pub chat_gap: bool,
    pub project_gap: bool,
    pub team_gap: bool,
}

impl PeerMessage {
    pub fn project(id: String, input: &EventInput) -> serde_json::Result<Self> {
        let topic = project_topic(&input.event);
        Ok(Self {
            id,
            topic: topic.into(),
            occurred_at_ms: input.occurred_at_ms,
            payload: serde_json::to_value(ProjectPayload {
                project_id: input.project_id.clone(),
                source: input.source.clone(),
                event: input.event.clone(),
            })?,
        })
    }

    pub fn chat(
        assignment: &ChatCollectorRequest,
        item: &SharedChatItem,
    ) -> serde_json::Result<Self> {
        Ok(Self {
            id: item.id.clone(),
            topic: chat_topic(&item.event).into(),
            occurred_at_ms: match &item.event {
                SharedChatEvent::Message { message } => message.occurred_at_ms,
                _ => item.occurred_at_ms.unwrap_or_default(),
            },
            payload: serde_json::to_value(ChatPayload {
                assignment: assignment.clone(),
                event: item.event.clone(),
            })?,
        })
    }
}

pub fn project_topic(event: &ProjectEvent) -> &'static str {
    match event {
        ProjectEvent::Donation { .. } => DONATION,
        ProjectEvent::DonationCorrection { .. } => DONATION_CORRECTION,
        ProjectEvent::InteractionRequested { .. } => INTERACTION_REQUESTED,
        ProjectEvent::Interaction { .. } => INTERACTION,
        ProjectEvent::ClientExecution { .. } => CLIENT_EXECUTION,
        ProjectEvent::LiveFormat { .. } => LIVE_FORMAT,
        ProjectEvent::RelayRoute { .. } => RELAY_ROUTE,
        ProjectEvent::Poll { .. } => POLL,
        ProjectEvent::TeamChat { .. } => TEAM_CHAT,
    }
}

pub fn chat_topic(event: &SharedChatEvent) -> &'static str {
    match event {
        SharedChatEvent::Message { .. } => CHAT_MESSAGE,
        SharedChatEvent::Delete { .. } => CHAT_DELETE,
        SharedChatEvent::Clear {} => CHAT_CLEAR,
    }
}
