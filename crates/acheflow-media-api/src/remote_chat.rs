//! Authenticated exchange of targeted chat work with a membership coordinator.
use crate::control::{ChatSender, ChatSenderRef};
use serde::{Deserialize, Serialize};

pub const VERSION: u16 = 2;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Exchange {
    pub version: u16,
    pub workspace_id: String,
    pub node_epoch: String,
    pub senders: Vec<ChatSender>,
    pub outgoing: Vec<SendRequest>,
    pub reports: Vec<Report>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SendRequest {
    pub request_id: String,
    pub target: String,
    pub sender: ChatSenderRef,
    pub text: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExchangePage {
    pub workspace_id: String,
    pub senders: Vec<ChatSender>,
    pub take: Vec<AssignedSend>,
    pub results: Vec<SendResult>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssignedSend {
    pub workspace_id: String,
    pub id: String,
    pub send: SendRequest,
    pub expires_at_ms: u64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum SendOutcome {
    Sent { external_id: Option<String> },
    Rejected {},
    Unknown {},
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Report {
    pub id: String,
    pub coordinator_id: String,
    pub node_epoch: String,
    pub outcome: SendOutcome,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SendResult {
    pub request_id: String,
    pub outcome: SendOutcome,
}
