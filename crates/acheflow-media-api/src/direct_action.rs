//! Acheflow permission for a device-local operation; no platform credentials.
use crate::access::Permission;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModerationTarget {
    pub cursor: u64,
    pub message_id: String,
    pub user_id: String,
}

pub fn required_permission(operation: &str) -> Option<Permission> {
    match operation {
        "chat.send" => Some(Permission::ChatSend),
        "chat.delete" => Some(Permission::ChatDelete),
        "user.timeout" => Some(Permission::UserTimeout),
        _ => None,
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthorizeDirectAction {
    pub workspace_id: String,
    pub provider: String,
    pub channel_id: String,
    #[serde(default)]
    pub stream_id: Option<String>,
    pub operation: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<ModerationTarget>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DirectActionPermission {
    pub server_id: String,
    pub user_id: String,
    pub device_id: String,
    pub workspace_id: String,
    pub provider: String,
    pub channel_id: String,
    #[serde(default)]
    pub stream_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moderation: Option<(String, ModerationTarget)>,
    pub server_time_ms: u64,
    pub valid_until_ms: u64,
}
