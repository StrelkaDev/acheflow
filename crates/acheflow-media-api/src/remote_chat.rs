//! Authenticated exchange of targeted chat work with a membership coordinator.
use crate::control::{ChatSender, ChatSenderRef, RemoteChatRoute};
use acheflow_extension_api::client_execution::Connection;
use serde::{Deserialize, Serialize};

pub const VERSION: u16 = 4;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Exchange {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub confirmations: Vec<Confirmation>,
    pub version: u16,
    pub workspace_id: String,
    pub project_id: crate::server_workspace::ProjectId,
    pub node_epoch: String,
    pub senders: Vec<ChatSender>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub interaction_executors: Vec<InteractionExecutor>,
    pub outgoing: Vec<WorkspaceCommand>,
    pub reports: Vec<Report>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lookup: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SendRequest {
    pub request_id: String,
    pub target: String,
    pub sender: ChatSenderRef,
    pub text: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InteractionTarget {
    pub route: Option<RemoteChatRoute>,
    pub client: Option<ChatSenderRef>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InteractionExecutor {
    pub target: InteractionTarget,
    pub server_name: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub interactions: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection: Option<Connection>,
}

impl InteractionExecutor {
    pub fn supports(&self, id: &str) -> bool {
        self.connection.as_ref().map_or_else(
            || self.interactions.iter().any(|entry| entry == id),
            |connection| {
                id.split_once(':')
                    .is_some_and(|(provider, _)| provider == connection.provider)
            },
        )
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InteractionRequest {
    pub request_id: String,
    pub interaction_id: String,
    pub executor: InteractionTarget,
}

// Keep existing chat requests and queued chat data readable.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum WorkspaceCommand {
    Chat(SendRequest),
    Interaction(InteractionRequest),
}

impl WorkspaceCommand {
    pub fn request_id(&self) -> &str {
        match self {
            Self::Chat(send) => &send.request_id,
            Self::Interaction(trigger) => &trigger.request_id,
        }
    }

    pub fn route(&self) -> Option<&RemoteChatRoute> {
        match self {
            Self::Chat(send) => send.sender.route.as_ref(),
            Self::Interaction(trigger) => trigger.executor.route.as_ref(),
        }
    }
}

impl From<SendRequest> for WorkspaceCommand {
    fn from(send: SendRequest) -> Self {
        Self::Chat(send)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExchangePage {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub challenges: Vec<Challenge>,
    pub workspace_id: String,
    pub project_id: crate::server_workspace::ProjectId,
    pub senders: Vec<ChatSender>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub interaction_executors: Vec<InteractionExecutor>,
    pub take: Vec<AssignedSend>,
    pub results: Vec<SendResult>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssignedSend {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<Box<crate::access::Session>>,
    pub workspace_id: String,
    pub project_id: crate::server_workspace::ProjectId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignment_revision: Option<u64>,
    pub id: String,
    pub send: WorkspaceCommand,
    pub expires_at_ms: u64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum SendOutcome {
    Sent { external_id: Option<String> },
    Rejected {},
    Unknown {},
}

#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Report {
    pub id: String,
    pub coordinator_id: String,
    pub node_epoch: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<SendOutcome>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub replicated: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SendResult {
    pub request_id: String,
    pub outcome: SendOutcome,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Challenge {
    pub nonce: String,
    pub request_id: String,
    pub fingerprint: [u8; 32],
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Confirmation {
    pub nonce: String,
    pub actor: crate::access::Session,
}
