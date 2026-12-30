//! Workspace-scoped election traffic relayed by anchors. Relay acknowledgments
//! only confirm delivery. The receiver's Raft instance determines how to vote.
use acheflow_media_api::server_membership::{DirectoryAttestation, ServerRoster};
use openraft::raft::{VoteRequest, VoteResponse};
use serde::{Deserialize, Serialize};

pub use crate::access::quorum_relay::{
    Client, ElectionLink, ElectionRelay, Receipt, Received, RelayNetworkFactory, Voter,
};
pub use acheflow_media_api::server_membership::QuorumNode;

/// Lifetime for newly signed election packets. A relay allows a small clock
/// difference in addition to this lifetime.
pub const MESSAGE_TTL_MS: u64 = 15_000;

openraft::declare_raft_types!(
    /// Type configuration for the election messages on the wire. Application
    /// log payloads do not travel over this protocol.
    pub VoteConfig: NodeId = String, Node = QuorumNode, D = String, R = (),
);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuorumGroup {
    pub network_id: String,
    /// Omitted for the network directory. Workspace groups keep their wire format.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    pub voters_revision: u64,
}

impl QuorumGroup {
    /// The zero wire revision identifies a workspace whose electorate is held
    /// in its own Raft log. Directory revisions still identify the bootstrap.
    pub(crate) fn workspace_raft(&self) -> bool {
        self.workspace_id.is_some() && self.voters_revision == 0
    }

    pub(crate) fn bootstrap_revision(&self) -> u64 {
        if self.workspace_raft() {
            1
        } else {
            self.voters_revision
        }
    }

    pub(crate) fn target<'a>(
        &self,
        roster: &'a ServerRoster,
    ) -> Option<&'a acheflow_media_api::server_membership::DirectoryVoters> {
        self.workspace_id
            .is_none()
            .then_some(roster.directory_voter_change.as_ref())
            .flatten()
    }

    pub(crate) fn committed<'a>(
        &self,
        roster: &'a ServerRoster,
    ) -> Option<&'a acheflow_media_api::server_membership::DirectoryVoters> {
        if self.workspace_id.is_some() {
            return None;
        }
        roster
            .directory_voter_history
            .last()
            .map(|commit| &commit.voters)
            .or(roster.directory_voters.as_ref())
    }

    pub(crate) fn permits_voter(
        &self,
        roster: &ServerRoster,
        bootstrap: &acheflow_media_api::server_membership::QuorumVoters,
        id: &str,
    ) -> bool {
        if id != roster.coordinator_id && !roster.members.iter().any(|member| member.id == id) {
            return false;
        }
        let includes = |voters: &acheflow_media_api::server_membership::DirectoryVoters| {
            voters
                .server_ids
                .binary_search_by(|node| node.as_str().cmp(id))
                .is_ok()
        };
        (self.workspace_raft() && QuorumNode::from_roster(roster, id).is_some())
            || includes(bootstrap)
            || (self.workspace_id.is_none()
                && self.active_learner(roster, id).is_some()
                && (self.target(roster).is_some_and(includes)
                    || roster
                        .directory_voter_history
                        .iter()
                        .any(|commit| includes(&commit.voters))))
    }

    pub(crate) fn learner<'a>(&self, roster: &'a ServerRoster, id: &str) -> Option<&'a QuorumNode> {
        if self.workspace_id.is_some() || !roster.directory_quorum_active {
            return None;
        }
        roster.directory_learners.get(id)
    }

    pub(crate) fn active_learner(&self, roster: &ServerRoster, id: &str) -> Option<QuorumNode> {
        if self.workspace_raft() {
            if id == roster.coordinator_id || roster.members.iter().any(|member| member.id == id) {
                return QuorumNode::from_roster(roster, id);
            }
            return None;
        }
        if id != roster.coordinator_id && !roster.members.iter().any(|member| member.id == id) {
            return None;
        }
        let node = QuorumNode::from_roster(roster, id)?;
        (self.learner(roster, id) == Some(&node)).then_some(node)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Election {
    Vote {
        request: VoteRequest<VoteConfig>,
    },
    PreVote {
        request: VoteRequest<VoteConfig>,
    },
    Reply {
        request_id: String,
        response: VoteResponse<VoteConfig>,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Packet {
    pub group: QuorumGroup,
    pub id: String,
    pub sender_id: String,
    pub recipient_id: String,
    pub expires_at_ms: u64,
    pub election: Election,
}

impl Packet {
    pub fn signing_bytes(&self) -> serde_json::Result<Vec<u8>> {
        serde_json::to_vec(&("acheflow-quorum-relay-election-v1", self))
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Poll {
    pub group: QuorumGroup,
    pub anchor_id: String,
    pub recipient_id: String,
    pub nonce: String,
    pub expires_at_ms: u64,
    pub received: Vec<String>,
}

impl Poll {
    pub fn signing_bytes(&self) -> serde_json::Result<Vec<u8>> {
        serde_json::to_vec(&("acheflow-quorum-relay-poll-v1", self))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Signed<T> {
    pub body: T,
    pub proof: DirectoryAttestation,
}

#[derive(Serialize, Deserialize)]
#[serde(
    tag = "type",
    content = "message",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum RelayRequest {
    Submit(Signed<Packet>),
    Poll(Signed<Poll>),
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Delivery {
    pub group: QuorumGroup,
    pub anchor_id: String,
    pub recipient_id: String,
    pub nonce: String,
    pub packets: Vec<Signed<Packet>>,
}

impl Delivery {
    pub fn signing_bytes(&self) -> serde_json::Result<Vec<u8>> {
        serde_json::to_vec(&("acheflow-quorum-relay-delivery-v1", self))
    }
}
