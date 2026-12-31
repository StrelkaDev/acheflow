//! Acheflow device permissions; independent of provider accounts and OAuth scopes.
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

mod permissions;
pub use permissions::*;

impl Permission {
    pub const AUDIO_MONITORING: [Self; 2] = [Self::StudioView, Self::AudioMonitor];
    pub const EXTENSION_PANEL_ACTION: [Self; 5] = [
        Self::ExtensionsConfigure,
        Self::ExtensionsRun,
        Self::ServerChatSend,
        Self::ScenesManage,
        Self::InteractiveManage,
    ];
    pub const WORKSPACE_MANAGEMENT: [Self; 5] = [
        Self::WorkspaceManage,
        Self::ScenesManage,
        Self::MediaManage,
        Self::ExtensionsConfigure,
        Self::ExtensionsRun,
    ];
    pub const WORKSPACE_DEACTIVATION: [Self; 3] = [
        Self::WorkspaceManage,
        Self::MediaManage,
        Self::ExtensionsRun,
    ];

    pub const MODES: [Self; 3] = [Self::LiveMode, Self::RelayMode, Self::ModerationMode];
    /// Fixed initial grants. Runtime registrations never extend this set.
    pub const BOOTSTRAP: [Self; 25] = [
        Self::StudioView,
        Self::InteractiveView,
        Self::ChatRead,
        Self::ChatSend,
        Self::ChatDelete,
        Self::UserTimeout,
        Self::ScenesManage,
        Self::MediaManage,
        Self::WorkspaceManage,
        Self::InteractiveManage,
        Self::ExtensionsConfigure,
        Self::ExtensionsRun,
        Self::ExtensionsUpload,
        Self::ExtensionsInstall,
        Self::AccessManage,
        Self::RelayManage,
        Self::AudioMonitor,
        Self::ServerConfigure,
        Self::ServerLogsRead,
        Self::ServerChatSend,
        Self::TeamChatRead,
        Self::TeamChatSend,
        Self::LiveMode,
        Self::RelayMode,
        Self::ModerationMode,
    ];
    /// Built-in keys used by the static client presets and labels.
    pub const ALL: [Self; 25] = Self::BOOTSTRAP;
    pub fn label(self) -> &'static str {
        match self {
            Self::LiveMode => "Live mode",
            Self::RelayMode => "Relay mode",
            Self::ModerationMode => "Moderation",
            Self::StudioView => "View studio",
            Self::InteractiveView => "View interactive",
            Self::ChatRead => "Read chat",
            Self::ChatSend => "Send chat",
            Self::ChatDelete => "Delete chat messages",
            Self::UserTimeout => "Timeout chat users",
            Self::ScenesManage => "Control scenes",
            Self::MediaManage => "Start / stop media",
            Self::WorkspaceManage => "Apply workspace configuration",
            Self::InteractiveManage => "Control interactive",
            Self::ExtensionsConfigure => "Configure extensions",
            Self::ExtensionsRun => "Run extensions",
            Self::ExtensionsUpload => "Upload extension packages",
            Self::ExtensionsInstall => "Install extensions",
            Self::AccessManage => "Manage device access",
            Self::RelayManage => "Manage Relay",
            Self::AudioMonitor => "Listen to live audio",
            Self::ServerConfigure => "Configure server",
            Self::ServerLogsRead => "Read server logs",
            Self::ServerChatSend => "Send chat as the server",
            Self::TeamChatRead => "Read team chat",
            Self::TeamChatSend => "Send team chat",
            _ => "Custom permission",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct User {
    pub id: String,
    pub name: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    #[serde(default)]
    pub user_id: String,
    pub id: String,
    pub name: String,
    pub permissions: BTreeSet<Permission>,
    pub expires_at_ms: u64,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    /// Target for the project portion of device.permissions.
    pub project_id: crate::server_workspace::ProjectId,
    pub user: User,
    pub server_id: String,
    pub device: Device,
}
/// A short-lived desktop request. Only the public ID goes to the browser.
/// The polling secret never leaves the desktop except in the POST body.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrowserLoginRequest {
    pub server_id: String,
    pub name: String,
}

#[derive(Serialize, Deserialize)]
pub struct BrowserLogin {
    pub server_id: String,
    pub id: String,
    pub secret: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairRequest {
    pub code: String,
    pub name: String,
}
// Deliberately no Debug on DTOs carrying bearer secrets or invitation codes.
#[derive(Serialize, Deserialize)]
pub struct PairResponse {
    pub session: Session,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InviteRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub participant_name: Option<String>,
    pub permissions: BTreeSet<Permission>,
}
#[derive(Serialize, Deserialize)]
pub struct Invitation {
    pub code: String,
    pub expires_at_ms: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Devices {
    #[serde(default)]
    pub participant_names: std::collections::BTreeMap<String, String>,
    pub devices: Vec<Device>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileRequest {
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UserAccess {
    pub name: String,
    pub server: Assignment,
    pub projects: std::collections::BTreeMap<crate::server_workspace::ProjectId, Assignment>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ceiling {
    Unrestricted,
    Only(BTreeSet<Permission>),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceLimits {
    pub ceiling: Ceiling,
    pub exclusions: BTreeSet<Permission>,
}
impl DeviceLimits {
    pub fn effective(&self, grants: &BTreeSet<Permission>) -> BTreeSet<Permission> {
        grants
            .difference(&self.exclusions)
            .filter(|p| match &self.ceiling {
                Ceiling::Unrestricted => true,
                Ceiling::Only(allowed) => allowed.contains(p),
            })
            .copied()
            .collect()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessAudit {
    pub time_ms: u64,
    pub actor: String,
    pub device: String,
    pub action: String,
    pub target: String,
    pub project_id: crate::server_workspace::ProjectId,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessDirectory {
    #[serde(default)]
    pub project_ids: std::collections::BTreeSet<crate::server_workspace::ProjectId>,
    pub project_id: crate::server_workspace::ProjectId,
    pub audit: Vec<AccessAudit>,
    pub actor_permissions: BTreeSet<Permission>,
    pub permissions: PermissionRegistry,
    pub roles: std::collections::BTreeMap<String, AccessRole>,
    pub owner_user: String,
    pub users: std::collections::BTreeMap<String, UserAccess>,
    pub devices: Vec<(Device, DeviceLimits)>,
}
