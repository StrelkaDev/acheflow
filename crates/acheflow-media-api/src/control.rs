use crate::{spatial::SpatialScene, workspace::Scene};
use acheflow_extension_api::{
    audience::{AudiencePoint, AudienceSnapshot},
    interaction::{ChatPage, CommandRule, Poll, PollRequest},
};
use serde::{Deserialize, Serialize};

/// Trusted Studio operator HTTP API; external executors use authenticated MCP.
/// Provider credentials and raw platform payloads are never accepted here.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StudioExecutorRequest {
    pub project_id: crate::server_workspace::ProjectId,
    pub workspace_id: String,
    pub client_id: String,
    pub operation: acheflow_extension_api::client_execution::ExecutorRequest,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ExtensionStatus {
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub entry_values: std::collections::BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub entries: Vec<acheflow_extension_api::registration::Entry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub id: String,
    pub name: String,
    pub state: String,
    pub error: Option<String>,
    pub capabilities: Vec<String>,
    pub account: Option<String>,
    #[serde(default)]
    pub instance_id: Option<String>,
    #[serde(default)]
    pub settings: Vec<acheflow_extension_api::integration::Setting>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ControlSnapshot {
    #[serde(default)]
    pub server_providers: Vec<crate::server_provider::ServerProviderStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_fingerprint: Option<String>,
    #[serde(default)]
    pub source_types: Vec<acheflow_extension_api::visual::RegisteredSourceType>,
    #[serde(default)]
    pub source_frames: Vec<acheflow_extension_api::visual::VisualSourceFrame>,
    #[serde(default)]
    pub client_capabilities: Vec<acheflow_extension_api::client_execution::CapabilityGrant>,
    #[serde(default)]
    pub client_executors: Vec<acheflow_extension_api::client_execution::ExecutorStatus>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chat_senders: Vec<ChatSender>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub interaction_executors: Vec<crate::remote_chat::InteractionExecutor>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub workspace_command_routing: bool,
    #[serde(default)]
    pub extension_settings: std::collections::BTreeMap<String, crate::workspace::ExtensionSettings>,
    pub panels: Vec<acheflow_extension_api::ExtensionPanel>,
    pub edit_revision: u64,
    pub workspace_id: Option<String>,
    pub project_id: Option<crate::server_workspace::ProjectId>,
    pub revision: u64,
    pub chat: ChatPage,
    pub audience: AudienceSnapshot,
    pub history: Vec<AudiencePoint>,
    pub polls: Vec<Poll>,
    pub commands: Vec<CommandRule>,
    pub extensions: Vec<ExtensionStatus>,
    pub channels: Vec<acheflow_extension_api::integration::Channel>,
    pub donations: Vec<acheflow_extension_api::integration::Donation>,
    pub interactions: Vec<acheflow_extension_api::integration::Interaction>,
    pub scenes: Vec<Scene>,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatSenderRef {
    pub client_id: String,
    pub generation: u64,
    pub connection_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<RemoteChatRoute>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoteChatRoute {
    pub server_id: String,
    pub coordinator_id: String,
    pub coordinator_epoch: String,
    pub node_epoch: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ChatSender {
    pub target: String,
    pub account_id: String,
    pub server_owned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_name: Option<String>,
    pub sender: ChatSenderRef,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ControlAction {
    SetCallbackProxy {
        url: String,
    },
    ForwardExtension {
        url: String,
        instance_id: String,
    },
    SetClientCapabilities {
        grants: Vec<acheflow_extension_api::client_execution::CapabilityGrant>,
    },
    InvokeEntry {
        id: String,
        instance_id: String,
        call: acheflow_extension_api::registration::Invocation,
    },
    ExtensionEvent {
        id: String,
        action_id: String,
        value: String,
        #[serde(default)]
        config: Option<std::collections::BTreeMap<String, String>>,
    },
    SendChat {
        targets: Vec<String>,
        text: String,
    },
    SendChatAs {
        target: String,
        sender: ChatSenderRef,
        text: String,
    },
    CreatePoll {
        poll: PollRequest,
    },
    ClosePoll {
        id: u64,
        cancel: bool,
    },
    SetCommand {
        command: CommandRule,
    },
    SetScene {
        scene_id: u32,
        spatial: SpatialScene,
    },
    SetExtension {
        id: String,
        enabled: bool,
        #[serde(default)]
        config: Option<std::collections::BTreeMap<String, String>>,
    },
    TriggerInteraction {
        id: String,
    },
    TriggerInteractionOn {
        id: String,
        executor: crate::remote_chat::InteractionTarget,
    },
    SetInteraction {
        interaction: acheflow_extension_api::integration::Interaction,
    },
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlRequest {
    pub workspace_id: String,
    pub project_id: crate::server_workspace::ProjectId,
    pub request_id: String,
    pub expected_revision: u64,
    pub action: ControlAction,
}
