//! Wire messages for authenticated, opaque workspace delivery through anchors.
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransportKeys {
    pub signing: [u8; 32],
    pub agreement: [u8; 32],
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CredentialsRequest {
    pub workspace_id: Option<String>,
    pub keys: TransportKeys,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemberClaims {
    pub network_id: String,
    pub server_id: String,
    pub workspace_id: Option<String>,
    pub keys: TransportKeys,
    pub expires_at_ms: u64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemberProof {
    pub claims: MemberClaims,
    pub signature: Vec<u8>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransportDirectory {
    pub issuer: [u8; 32],
    pub members: Vec<MemberProof>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PacketHeader {
    pub id: String,
    pub network_id: String,
    pub workspace_id: String,
    pub sender_id: String,
    pub recipient_id: String,
    pub recipient_key: [u8; 32],
    pub expires_at_ms: u64,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SealedPacket {
    pub header: PacketHeader,
    pub sender: MemberProof,
    pub recipient: MemberProof,
    pub nonce: [u8; 12],
    pub tag: [u8; 16],
    pub ciphertext: Vec<u8>,
    pub signature: Vec<u8>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PollRequest {
    pub anchor_id: String,
    pub member: MemberProof,
    pub acknowledged: Vec<String>,
    pub signature: Vec<u8>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PollResponse {
    pub packets: Vec<SealedPacket>,
}
