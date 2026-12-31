use super::*;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Server,
    Project,
}

/// Bounded, canonical ASCII key. Untrusted identifiers are never interned.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Permission([u8; 129]);

impl std::fmt::Debug for Permission {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.id())
    }
}
impl Serialize for Permission {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.id())
    }
}
impl<'de> Deserialize<'de> for Permission {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Self::parse(&String::deserialize(d)?)
            .ok_or_else(|| serde::de::Error::custom("Invalid permission ID"))
    }
}
#[allow(non_upper_case_globals)]
impl Permission {
    const fn key(id: &str) -> Self {
        let mut bytes = [0; 129];
        let mut i = 0;
        while i < id.len() {
            bytes[i] = id.as_bytes()[i];
            i += 1;
        }
        Self(bytes)
    }
    pub fn id(&self) -> &str {
        let len = self.0.iter().position(|b| *b == 0).unwrap_or(129);
        std::str::from_utf8(&self.0[..len]).expect("ASCII key")
    }
    pub fn parse(id: &str) -> Option<Self> {
        let (owner, key) = id.split_once(':')?;
        for (part, dots) in [(owner, false), (key, true)] {
            if !(1..=64).contains(&part.len())
                || !part.bytes().enumerate().all(|(i, b)| {
                    b.is_ascii_lowercase()
                        || b.is_ascii_digit()
                        || i > 0 && (matches!(b, b'-' | b'_') || dots && b == b'.')
                })
            {
                return None;
            }
        }
        Some(Self::key(id))
    }
    pub const StudioView: Self = Self::key("acheflow:studio_view");
    pub const InteractiveView: Self = Self::key("acheflow:interactive_view");
    pub const ChatRead: Self = Self::key("acheflow:chat_read");
    pub const ChatSend: Self = Self::key("acheflow:chat_send");
    pub const ChatDelete: Self = Self::key("acheflow:chat_delete");
    pub const UserTimeout: Self = Self::key("acheflow:user_timeout");
    pub const ScenesManage: Self = Self::key("acheflow:scenes_manage");
    pub const MediaManage: Self = Self::key("acheflow:media_manage");
    pub const WorkspaceManage: Self = Self::key("acheflow:workspace_manage");
    pub const InteractiveManage: Self = Self::key("acheflow:interactive_manage");
    pub const ExtensionsConfigure: Self = Self::key("acheflow:extensions_configure");
    pub const ExtensionsRun: Self = Self::key("acheflow:extensions_run");
    pub const ExtensionsUpload: Self = Self::key("acheflow:extensions_upload");
    pub const ExtensionsInstall: Self = Self::key("acheflow:extensions_install");
    pub const AccessManage: Self = Self::key("acheflow:access_manage");
    pub const RelayManage: Self = Self::key("acheflow:relay_manage");
    pub const AudioMonitor: Self = Self::key("acheflow:audio_monitor");
    pub const ServerConfigure: Self = Self::key("acheflow:server_configure");
    pub const ServerLogsRead: Self = Self::key("acheflow:server_logs_read");
    pub const ServerChatSend: Self = Self::key("acheflow:server_chat_send");
    pub const TeamChatRead: Self = Self::key("acheflow:team_chat_read");
    pub const TeamChatSend: Self = Self::key("acheflow:team_chat_send");
    pub const LiveMode: Self = Self::key("acheflow:live_mode");
    pub const RelayMode: Self = Self::key("acheflow:relay_mode");
    pub const ModerationMode: Self = Self::key("acheflow:moderation_mode");
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PermissionRegistry(BTreeMap<Permission, Scope>);
impl Default for PermissionRegistry {
    fn default() -> Self {
        use Permission as P;
        Self(
            P::ALL
                .into_iter()
                .map(|p| {
                    let scope = match p {
                        P::AccessManage
                        | P::ServerConfigure
                        | P::ServerLogsRead
                        | P::ExtensionsUpload
                        | P::ExtensionsInstall
                        | P::TeamChatRead
                        | P::TeamChatSend
                        | P::LiveMode
                        | P::RelayMode
                        | P::ModerationMode => Scope::Server,
                        _ => Scope::Project,
                    };
                    (p, scope)
                })
                .collect(),
        )
    }
}
impl PermissionRegistry {
    pub fn register(
        &mut self,
        package: &str,
        permission: Permission,
        scope: Scope,
    ) -> Result<(), &'static str> {
        if matches!(package, "acheflow" | "ui")
            || permission.id().split_once(':').map(|v| v.0) != Some(package)
            || self.0.contains_key(&permission)
        {
            return Err("Invalid permission owner or duplicate permission");
        }
        self.0.insert(permission, scope);
        Ok(())
    }
    pub fn scope(&self, p: &Permission) -> Option<Scope> {
        self.0.get(p).copied()
    }
    pub fn in_scope(&self, scope: Scope) -> BTreeSet<Permission> {
        self.0
            .iter()
            .filter_map(|(p, s)| (*s == scope).then_some(*p))
            .collect()
    }
    /// Local Studio before any workspace has been activated.
    pub fn studio() -> crate::server_workspace::ProjectId {
        "0".repeat(64).try_into().unwrap()
    }
    pub fn split(&self, name: String, grants: BTreeSet<Permission>) -> UserAccess {
        let (server, project) = grants
            .into_iter()
            .partition(|p| self.scope(p) == Some(Scope::Server));
        UserAccess {
            name,
            server: Assignment {
                grants: server,
                ..Default::default()
            },
            projects: [(
                Self::studio(),
                Assignment {
                    grants: project,
                    ..Default::default()
                },
            )]
            .into(),
        }
    }
}

#[derive(Clone, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Assignment {
    pub grants: BTreeSet<Permission>,
    pub denials: BTreeSet<Permission>,
    pub roles: BTreeSet<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccessRole {
    pub name: String,
    pub scope: Scope,
    pub grants: BTreeSet<Permission>,
    pub template: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum RoleChange {
    OwnerPermission {
        permission: Permission,
        grant: bool,
    },
    Save {
        id: Option<String>,
        role: AccessRole,
    },
    Copy {
        template: String,
        name: String,
    },
    Remove {
        id: String,
    },
}
