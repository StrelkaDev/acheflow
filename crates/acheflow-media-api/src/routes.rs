//! Single-source, pull-based subscriptions to live extension journals.
use crate::server_workspace::ProjectId;
use acheflow_extension_api::discovery::Descriptor;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Endpoint {
    pub host_id: String,
    pub instance_id: String,
    pub generation: String,
    pub operation: Descriptor,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api: Option<String>,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stream {
    pub workspace_id: String,
    pub project_id: Option<ProjectId>,
    pub origin: Endpoint,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cursor {
    pub stream: Stream,
    pub after: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Subscription {
    pub stream: Stream,
    pub cursor: Option<Cursor>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub position: u64,
    pub id: String,
    pub correlation_id: String,
    pub published_at_ms: u64,
    pub expires_at_ms: u64,
    pub payload: serde_json::Value,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Page {
    pub cursor: Cursor,
    pub events: Vec<Event>,
    pub gap: bool,
    pub more: bool,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub id: String,
    pub action_id: String,
    pub target: Endpoint,
    pub text: String,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Poll {
    pub subscription: Subscription,
    pub rule: Option<Rule>,
    pub reward: Option<RewardBinding>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReceiptQuery {
    pub workspace_id: String,
    pub project_id: ProjectId,
    pub delivery_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RewardBinding {
    pub id: String,
    pub reward_id: String,
    pub device: NamedAction,
    pub scene: NamedAction,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NamedAction {
    pub interaction_id: String,
    pub executor: crate::remote_chat::InteractionTarget,
}
