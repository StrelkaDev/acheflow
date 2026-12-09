//! Workspace-scoped election traffic relayed by anchors. Relay acknowledgments
//! only confirm delivery. The receiver's Raft instance determines how to vote.
use acheflow_media_api::server_membership::DirectoryAttestation;
use openraft::raft::{VoteRequest, VoteResponse};
use serde::{Deserialize, Serialize};

pub use crate::access::quorum_relay::{Client, ElectionLink, ElectionRelay, Receipt, Received, Voter};

/// Lifetime for newly signed election packets. A relay allows a small clock
/// difference in addition to this lifetime.
pub const MESSAGE_TTL_MS: u64 = 15_000;

openraft::declare_raft_types!(
    /// Type configuration for the election messages on the wire. Application
    /// log payloads do not travel over this protocol.
    pub VoteConfig: NodeId = String, D = String, R = (),
);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceGroup {
    pub network_id: String,
    pub workspace_id: String,
    pub voters_revision: u64,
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
    pub group: WorkspaceGroup,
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
    pub group: WorkspaceGroup,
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
    pub group: WorkspaceGroup,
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
