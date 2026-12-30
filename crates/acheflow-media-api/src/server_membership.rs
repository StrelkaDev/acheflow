//! Server membership uses its own credentials, separate from user sessions.
use crate::{
    peer_messages::{ActiveWorkspace, ServerMessageSupport},
    server_workspace::{SavedProject, SharedExecutorRules},
};
use acheflow_extension_api::interaction::ChatMessage;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServerRole {
    Live,
    Relay,
    Moderation,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ServerMember {
    pub id: String,
    pub name: String,
    pub role: ServerRole,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ServerRoster {
    pub coordinator_id: String,
    /// Omitted for rosters whose network ID is the original coordinator ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_id: Option<String>,
    pub revision: u64,
    pub members: Vec<ServerMember>,
    /// Advertised stable transport endpoints, keyed by server identity.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub anchors: BTreeMap<String, String>,
    /// Durable signing keys for quorum traffic, authenticated by the directory.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub quorum_keys: BTreeMap<String, [u8; 32]>,
    /// X25519 public keys for encrypted quorum replication.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub quorum_agreement_keys: BTreeMap<String, [u8; 32]>,
    /// Voting configuration for the network directory, independent of workspaces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directory_voters: Option<DirectoryVoters>,
    /// Once published, this roster's voting configuration is bound to the Raft log.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub directory_quorum_active: bool,
    /// Identities admitted to replicate the directory log without a vote.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub directory_learners: BTreeMap<String, QuorumNode>,
    /// Authorized target for changing the active Raft voting configuration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directory_voter_change: Option<DirectoryVoters>,
    /// Confirmed changes in order, while the initial voters identify the log.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub directory_voter_history: Vec<DirectoryVoterCommit>,
    /// Commitment to the credential verifiers held by the coordinator and anchors.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directory_credentials_digest: Option<String>,
    /// The issuer has permanently stopped accepting legacy directory mutations.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub directory_writes_sealed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuorumNode {
    pub signing_key: [u8; 32],
    pub agreement_key: [u8; 32],
}

impl QuorumNode {
    pub fn from_roster(roster: &ServerRoster, id: &str) -> Option<Self> {
        Some(Self {
            signing_key: *roster.quorum_keys.get(id)?,
            agreement_key: *roster.quorum_agreement_keys.get(id)?,
        })
    }
}

impl ServerRoster {
    pub fn network_id(&self) -> &str {
        self.network_id.as_deref().unwrap_or(&self.coordinator_id)
    }

    pub fn normalize_network_id(&mut self) {
        if self.network_id.as_ref() == Some(&self.coordinator_id) {
            self.network_id = None;
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum SetServerAnchor {
    Enabled { url: String },
    Disabled,
}

#[derive(Serialize, Deserialize)]
pub struct PeerSnapshot {
    #[serde(flatten)]
    pub roster: ServerRoster,
    #[serde(default)]
    pub saved_project: Option<SavedProject>,
    /// Rules of the exact saved project revision carried by this snapshot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executor_rules: Option<SharedExecutorRules>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub message_support: Vec<ServerMessageSupport>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub workspace_voters: BTreeMap<String, WorkspaceVoters>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directory_authority: Option<DirectoryAttestation>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DirectoryAttestation {
    pub public_key: [u8; 32],
    pub signature: Vec<u8>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuorumAgreement {
    pub key: [u8; 32],
    pub proof: DirectoryAttestation,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransferDirectory {
    pub successor_id: String,
    pub expected_revision: u64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DirectoryHandoffStatus {
    pub successor_id: String,
    pub directory_revision: u64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuorumVoters {
    pub revision: u64,
    pub server_ids: Vec<String>,
}

impl QuorumVoters {
    pub fn majority(&self) -> usize {
        self.server_ids.len() / 2 + 1
    }
}

pub type WorkspaceVoters = QuorumVoters;
pub type DirectoryVoters = QuorumVoters;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DirectoryVoterCommit {
    pub voters: DirectoryVoters,
    pub log_index: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetWorkspaceVoters {
    pub expected_revision: u64,
    pub server_ids: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceVoterReplacement {
    pub revision: u64,
    pub offline_after_secs: u64,
    /// Authorized standbys in preference order. An empty list turns replacement off.
    pub standby_ids: Vec<String>,
}

impl Default for WorkspaceVoterReplacement {
    fn default() -> Self {
        Self {
            revision: 0,
            offline_after_secs: 30,
            standby_ids: Vec::new(),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransferWorkspaceLeadership {
    pub expected_revision: u64,
    pub server_id: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetDirectoryVoters {
    pub expected_revision: u64,
    pub server_ids: Vec<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerInviteRequest {
    pub role: ServerRole,
}

// Keep credentials out of diagnostics.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerJoinRequest {
    pub code: String,
    pub server_id: String,
    pub name: String,
}

#[derive(Serialize, Deserialize)]
pub struct ServerJoinResponse {
    pub token: String,
    pub roster: ServerRoster,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConnectServerRequest {
    pub coordinator_url: String,
    pub code: String,
    pub name: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServerConnectionState {
    Standalone,
    Pending,
    Connected,
    Unreachable,
    Incompatible,
    Revoked,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ServerConnection {
    pub state: ServerConnectionState,
    pub coordinator_url: Option<String>,
    pub roster: Option<ServerRoster>,
    pub can_connect: bool,
    #[serde(default)]
    pub can_disconnect: bool,
    #[serde(default)]
    pub local_project: Option<SavedProject>,
    #[serde(default)]
    pub coordinator_project: Option<SavedProject>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub message_support: Vec<ServerMessageSupport>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub workspace_voters: BTreeMap<String, WorkspaceVoters>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directory_replica: Option<DirectoryReplicaStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directory_handoff: Option<DirectoryHandoffStatus>,
    /// Live read-only directory route verified through a recovery certificate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directory_recovery: Option<DirectoryRecoveryStatus>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub directory_roles_writable: bool,
    /// Present when the local workspace uses a separate Raft authority.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_rules_writable: Option<bool>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DirectoryRecoveryStatus {
    pub anchor_id: String,
    pub endpoint: String,
    pub roster_revision: u64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DirectoryReplicaStatus {
    pub roster_revision: u64,
    pub caught_up: bool,
}

impl ServerConnection {
    /// Currently advertised workspace groups. This directory is not a voting configuration.
    pub fn active_workspace_groups(&self) -> BTreeMap<&str, Vec<&str>> {
        let mut groups = BTreeMap::<&str, Vec<&str>>::new();
        for node in &self.message_support {
            if node.valid_for_ms > 0
                && let Some(ActiveWorkspace::Active { id }) = &node.workspace
            {
                groups.entry(id).or_default().push(&node.server_id);
            }
        }
        groups
    }

    /// Ordered candidates based on current announcements. This does not elect
    /// a leader or establish that a candidate has a current log.
    pub fn workspace_candidates(&self, workspace_id: &str) -> Option<WorkspaceCandidates<'_>> {
        let roster = self.roster.as_ref()?;
        let voters = self.workspace_voters.get(workspace_id)?;
        let active = self
            .message_support
            .iter()
            .filter(|node| {
                node.valid_for_ms > 0
                    && node
                        .workspace
                        .as_ref()
                        .is_some_and(|workspace| workspace.matches(workspace_id))
            })
            .map(|node| node.server_id.as_str())
            .collect::<BTreeSet<_>>();
        let mut candidates = voters
            .server_ids
            .iter()
            .map(String::as_str)
            .filter(|&id| {
                active.contains(id)
                    && (roster.coordinator_id == id
                        || roster.members.iter().any(|member| member.id == id))
            })
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>();
        candidates.sort_unstable_by_key(|&id| (!roster.anchors.contains_key(id), id));
        Some(WorkspaceCandidates {
            ordered: candidates,
            majority: voters.majority(),
        })
    }
}

pub struct WorkspaceCandidates<'a> {
    pub ordered: Vec<&'a str>,
    pub majority: usize,
}

#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatCollectorRequest {
    pub provider: String,
    pub channel_id: String,
    pub worker_id: String,
    /// Omit when acquiring an assignment. A renewal must name the current generation.
    pub generation: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct ChatCollectorLease {
    pub generation: String,
    /// Measured conservatively from when the executor started the request.
    pub valid_for_ms: u64,
}

pub const SHARED_CHAT_BATCH: usize = 6;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum SharedChatEvent {
    Message { message: ChatMessage },
    Delete { message_id: String },
    Clear {},
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SharedChatItem {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub occurred_at_ms: Option<u64>,
    pub event: SharedChatEvent,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SharedChatPublish {
    pub workspace_id: String,
    pub assignment: ChatCollectorRequest,
    pub items: Vec<SharedChatItem>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SharedChatRecord {
    pub cursor: u64,
    pub provider: String,
    pub channel_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub occurred_at_ms: Option<u64>,
    pub event: SharedChatEvent,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct SharedChatCursor {
    pub epoch: Option<String>,
    pub after: u64,
}

#[derive(Serialize, Deserialize)]
pub struct SharedChatQuery {
    pub workspace_id: String,
    pub epoch: Option<String>,
    pub after: u64,
}

#[derive(Serialize, Deserialize)]
pub struct SharedChatPage {
    pub epoch: String,
    pub records: Vec<SharedChatRecord>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub gap: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ChatHistoryCursor {
    pub epoch: String,
    pub before: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatHistoryQuery {
    pub workspace_id: String,
    pub epoch: Option<String>,
    pub before: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ChatHistoryPage {
    pub records: Vec<ChatHistoryRecord>,
    pub older: Option<ChatHistoryCursor>,
    pub gap: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ChatHistoryRecord {
    pub cursor: u64,
    pub provider: String,
    pub channel_id: String,
    pub occurred_at_ms: Option<u64>,
    pub event: ChatHistoryEvent,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ChatHistoryEvent {
    Message { display_name: String, text: String },
    Redacted {},
    Delete { message_id: String },
    Clear {},
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::peer_messages::MessageSupport;

    #[test]
    fn workspace_candidate_order_prefers_anchors_without_changing_the_voting_majority() {
        let connection_state = ServerConnectionState::Connected;
        let roster = ServerRoster {
            quorum_keys: Default::default(),
            quorum_agreement_keys: Default::default(),
            directory_voters: None,
            directory_quorum_active: false,
            directory_learners: Default::default(),
            directory_voter_change: None,
            directory_voter_history: Vec::new(),
            directory_credentials_digest: None,
            directory_writes_sealed: false,
            network_id: None,
            coordinator_id: "network".into(),
            revision: 1,
            members: ["live", "relay", "preferred", "foreign", "expired"]
                .into_iter()
                .map(|id| ServerMember {
                    id: id.into(),
                    name: id.into(),
                    role: ServerRole::Live,
                })
                .collect(),
            anchors: [
                ("preferred".into(), "https://anchor.invalid".into()),
                ("foreign".into(), "https://other.invalid".into()),
                ("relay".into(), "https://relay.invalid".into()),
            ]
            .into(),
        };
        let report = |server: &str, workspace: &str, lifetime| ServerMessageSupport {
            server_id: server.into(),
            support: MessageSupport {
                versions: vec![1],
                topics: vec![],
            },
            workspace: Some(ActiveWorkspace::Active {
                id: workspace.into(),
            }),
            valid_for_ms: lifetime,
        };
        let mut connection = ServerConnection {
            state: connection_state,
            roster: Some(roster),
            local_project: None,
            coordinator_project: None,
            coordinator_url: None,
            can_connect: false,
            can_disconnect: false,
            directory_replica: None,
            directory_handoff: None,
            directory_recovery: None,
            directory_roles_writable: false,
            workspace_rules_writable: None,
            message_support: vec![
                report("network", "other", 1000),
                report("live", "stream", 1000),
                report("live", "stream", 1000),
                report("preferred", "stream", 1000),
                report("relay", "stream", 1000),
                report("foreign", "other", 1000),
                report("expired", "stream", 0),
                report("removed", "stream", 1000),
            ],
            workspace_voters: [
                (
                    "stream".into(),
                    WorkspaceVoters {
                        revision: 4,
                        server_ids: ["live", "preferred", "foreign", "expired", "removed"]
                            .into_iter()
                            .map(str::to_owned)
                            .collect(),
                    },
                ),
                (
                    "other".into(),
                    WorkspaceVoters {
                        revision: 1,
                        server_ids: vec!["network".into()],
                    },
                ),
            ]
            .into(),
        };

        let stream = connection.workspace_candidates("stream").unwrap();
        assert_eq!(stream.ordered, ["preferred", "live"]);
        assert_eq!(stream.majority, 3);

        connection
            .message_support
            .iter_mut()
            .find(|node| node.server_id == "preferred")
            .unwrap()
            .workspace = Some(ActiveWorkspace::Active { id: "other".into() });
        let stream = connection.workspace_candidates("stream").unwrap();
        assert_eq!(stream.ordered, ["live"]);
        assert_eq!(stream.majority, 3);
        assert_eq!(
            connection.workspace_candidates("other").unwrap().ordered,
            ["network"]
        );
        assert!(connection.workspace_candidates("unconfigured").is_none());
    }
}
