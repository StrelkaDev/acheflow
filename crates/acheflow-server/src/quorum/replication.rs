//! Authenticated encryption for one bounded quorum replication frame.
pub use crate::access::quorum_relay::ReceivedFrame;

use super::relay::{MESSAGE_TTL_MS, Poll, Signed, WorkspaceGroup};
use acheflow_media_api::server_membership::DirectoryAttestation;
use serde::{Deserialize, Serialize};
use std::io;

pub const MAX_REPLICATION_BYTES: usize = 64 * 1024;
pub(crate) const MAX_FRAME_WIRE_BYTES: usize = 4 * MAX_REPLICATION_BYTES + 8 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplicationKind {
    AppendEntries,
    AppendReply,
    SnapshotChunk,
    SnapshotReply,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Header {
    pub group: WorkspaceGroup,
    pub id: String,
    pub sender_id: String,
    pub recipient_id: String,
    pub kind: ReplicationKind,
    pub expires_at_ms: u64,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SealedFrame {
    pub header: Header,
    pub nonce: [u8; 12],
    pub tag: [u8; 16],
    pub ciphertext: Vec<u8>,
    pub proof: DirectoryAttestation,
}

impl SealedFrame {
    pub(crate) fn signing_bytes(&self) -> serde_json::Result<Vec<u8>> {
        signing_bytes(&self.header, &self.nonce, &self.tag, &self.ciphertext)
    }
}

pub(crate) fn signing_bytes(
    header: &Header,
    nonce: &[u8; 12],
    tag: &[u8; 16],
    ciphertext: &[u8],
) -> serde_json::Result<Vec<u8>> {
    serde_json::to_vec(&(
        "acheflow-signed-quorum-replication-v1",
        header,
        nonce,
        tag,
        openssl::sha::sha256(ciphertext),
    ))
}

impl Header {
    pub(crate) fn valid_at(&self, len: usize, now: u64) -> bool {
        self.id.len() == 32
            && self.id.bytes().all(|byte| byte.is_ascii_hexdigit())
            && self.sender_id != self.recipient_id
            && len > 0
            && len <= MAX_REPLICATION_BYTES
            && self.expires_at_ms > now
            && self.expires_at_ms - now <= MESSAGE_TTL_MS + 5_000
    }
}

#[derive(Serialize, Deserialize)]
#[serde(transparent)]
pub struct ReplicationPoll(pub Poll);

impl ReplicationPoll {
    pub(crate) fn signing_bytes(&self) -> serde_json::Result<Vec<u8>> {
        serde_json::to_vec(&("acheflow-quorum-replication-poll-v1", &self.0))
    }
}

#[derive(Serialize, Deserialize)]
#[serde(
    tag = "type",
    content = "message",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum ReplicationRequest {
    Submit(SealedFrame),
    Poll(Signed<ReplicationPoll>),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplicationDelivery {
    pub group: WorkspaceGroup,
    pub anchor_id: String,
    pub recipient_id: String,
    pub nonce: String,
    pub frames: Vec<SealedFrame>,
}

impl ReplicationDelivery {
    pub(crate) fn signing_bytes(&self) -> serde_json::Result<Vec<u8>> {
        // The sender signatures already bind each frame's ciphertext.
        let proofs: Vec<_> = self.frames.iter().map(|frame| &frame.proof).collect();
        serde_json::to_vec(&(
            "acheflow-quorum-replication-delivery-v1",
            &self.group,
            &self.anchor_id,
            &self.recipient_id,
            &self.nonce,
            proofs,
        ))
    }
}

pub trait ReplicationPeer {
    fn seal_frame(&self, header: Header, data: &[u8]) -> io::Result<SealedFrame>;
    fn open_frame(&self, expected: &WorkspaceGroup, frame: &SealedFrame) -> io::Result<Vec<u8>>;
}
