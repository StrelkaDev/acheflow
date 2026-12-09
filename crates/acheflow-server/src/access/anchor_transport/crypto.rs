use super::*;
use crate::packet_crypto;
use openssl::{
    pkey::{Id, PKey, Private},
    sign::{Signer, Verifier},
};

pub(super) struct Identity {
    signing: PKey<Private>,
    agreement: PKey<Private>,
    pub keys: TransportKeys,
}

impl Identity {
    pub fn new() -> Result<Self, Error> {
        let signing = PKey::generate_ed25519().map_err(|_| unavailable())?;
        let agreement = PKey::generate_x25519().map_err(|_| unavailable())?;
        let raw = |key: &PKey<Private>| {
            key.raw_public_key()
                .ok()
                .and_then(|key| key.try_into().ok())
                .ok_or_else(unavailable)
        };
        let keys = TransportKeys {
            signing: raw(&signing)?,
            agreement: raw(&agreement)?,
        };
        Ok(Self {
            signing,
            agreement,
            keys,
        })
    }

    pub fn issue(&self, claims: MemberClaims) -> Result<MemberProof, Error> {
        let signature = self.sign(&("acheflow-anchor-member-v1", &claims))?;
        Ok(MemberProof { claims, signature })
    }

    fn sign(&self, message: &impl serde::Serialize) -> Result<Vec<u8>, Error> {
        Signer::new_without_digest(&self.signing)
            .map_err(|_| unavailable())?
            .sign_oneshot_to_vec(&encoded(message)?)
            .map_err(|_| unavailable())
    }

    pub fn poll(
        &self,
        anchor_id: String,
        member: MemberProof,
        acknowledged: Vec<String>,
    ) -> Result<PollRequest, Error> {
        let signature = self.sign(&poll_payload(&anchor_id, &member, &acknowledged))?;
        Ok(PollRequest {
            anchor_id,
            member,
            acknowledged,
            signature,
        })
    }

    pub fn seal(
        &self,
        sender: MemberProof,
        recipient: MemberProof,
        payload: &[u8],
    ) -> Result<SealedPacket, Error> {
        let workspace_id = sender.claims.workspace_id.clone().ok_or_else(invalid)?;
        if sender.claims.keys != self.keys
            || recipient.claims.workspace_id.as_deref() != Some(&workspace_id)
            || recipient.claims.network_id != sender.claims.network_id
            || payload.is_empty()
            || payload.len() > MAX_PAYLOAD
        {
            return Err(invalid());
        }
        let header = PacketHeader {
            id: registry::random(16)?,
            network_id: sender.claims.network_id.clone(),
            workspace_id,
            sender_id: sender.claims.server_id.clone(),
            recipient_id: recipient.claims.server_id.clone(),
            recipient_key: recipient.claims.keys.agreement,
            expires_at_ms: sender
                .claims
                .expires_at_ms
                .min(recipient.claims.expires_at_ms),
        };
        let aad = encoded(&header)?;
        let peer = &recipient.claims.keys.agreement;
        let key =
            packet_crypto::shared_key(&self.agreement, peer, b"acheflow-anchor-packet-v1", &aad)
                .map_err(|_| invalid())?;
        let packet_crypto::Ciphertext {
            nonce,
            tag,
            bytes: ciphertext,
        } = packet_crypto::seal(&key, &aad, payload).map_err(|_| unavailable())?;
        let signature = self.sign(&packet_payload(&header, &nonce, &tag, &ciphertext))?;
        Ok(SealedPacket {
            header,
            sender,
            recipient,
            nonce,
            tag,
            ciphertext,
            signature,
        })
    }

    pub fn open(&self, packet: &SealedPacket) -> Result<Vec<u8>, Error> {
        if packet.recipient.claims.keys != self.keys {
            return Err(invalid());
        }
        let aad = encoded(&packet.header)?;
        let peer = &packet.sender.claims.keys.agreement;
        let key =
            packet_crypto::shared_key(&self.agreement, peer, b"acheflow-anchor-packet-v1", &aad)
                .map_err(|_| invalid())?;
        packet_crypto::open(&key, &aad, &packet.nonce, &packet.tag, &packet.ciphertext)
            .map_err(|_| invalid())
    }
}

fn encoded(value: &impl serde::Serialize) -> Result<Vec<u8>, Error> {
    serde_json::to_vec(value).map_err(|_| invalid())
}

fn verify(key: &[u8; 32], message: &impl serde::Serialize, signature: &[u8]) -> Result<(), Error> {
    if signature.len() != 64 {
        return Err(invalid());
    }
    let key = PKey::public_key_from_raw_bytes(key, Id::ED25519).map_err(|_| invalid())?;
    let result = Verifier::new_without_digest(&key)
        .map_err(|_| invalid())?
        .verify_oneshot(signature, &encoded(message)?)
        .map_err(|_| invalid())?;
    result.then_some(()).ok_or_else(invalid)
}

fn packet_payload<'a>(
    header: &'a PacketHeader,
    nonce: &'a [u8; 12],
    tag: &'a [u8; 16],
    ciphertext: &'a [u8],
) -> impl serde::Serialize + 'a {
    ("acheflow-anchor-packet-v1", header, nonce, tag, ciphertext)
}

fn poll_payload<'a>(
    anchor: &'a str,
    member: &'a MemberProof,
    ack: &'a [String],
) -> impl serde::Serialize + 'a {
    ("acheflow-anchor-poll-v1", anchor, member, ack)
}

pub(super) fn verify_proof(
    issuer: &[u8; 32],
    proof: &MemberProof,
    network: &str,
    time: u64,
) -> Result<(), Error> {
    let claim = &proof.claims;
    if claim.network_id != network
        || claim.expires_at_ms <= time
        || claim.expires_at_ms > time.saturating_add(PROOF_MS + CLOCK_SKEW_MS)
    {
        return Err(invalid());
    }
    verify(
        issuer,
        &("acheflow-anchor-member-v1", claim),
        &proof.signature,
    )
}

pub(super) fn verify_packet(
    issuer: &[u8; 32],
    packet: &SealedPacket,
    network: &str,
    time: u64,
) -> Result<(), Error> {
    let header = &packet.header;
    let (sender, recipient) = (&packet.sender.claims, &packet.recipient.claims);
    if !valid_packet_id(&header.id)
        || header.network_id != network
        || header.sender_id != sender.server_id
        || header.recipient_id != recipient.server_id
        || header.sender_id == header.recipient_id
        || header.recipient_key != recipient.keys.agreement
        || sender.workspace_id.as_deref() != Some(&header.workspace_id)
        || recipient.workspace_id.as_deref() != Some(&header.workspace_id)
        || header.expires_at_ms <= time
        || header.expires_at_ms > sender.expires_at_ms.min(recipient.expires_at_ms)
        || packet.ciphertext.is_empty()
        || packet.ciphertext.len() > MAX_PAYLOAD
    {
        return Err(invalid());
    }
    verify_proof(issuer, &packet.sender, network, time)?;
    verify_proof(issuer, &packet.recipient, network, time)?;
    verify(
        &sender.keys.signing,
        &packet_payload(header, &packet.nonce, &packet.tag, &packet.ciphertext),
        &packet.signature,
    )
}

pub(super) fn verify_poll(
    issuer: &[u8; 32],
    poll: &PollRequest,
    network: &str,
    anchor: &str,
    time: u64,
) -> Result<(), Error> {
    if poll.anchor_id != anchor
        || poll.acknowledged.len() > MAX_PER_RECIPIENT
        || poll.acknowledged.iter().any(|id| !valid_packet_id(id))
        || poll.member.claims.workspace_id.is_none()
    {
        return Err(invalid());
    }
    verify_proof(issuer, &poll.member, network, time)?;
    verify(
        &poll.member.claims.keys.signing,
        &poll_payload(&poll.anchor_id, &poll.member, &poll.acknowledged),
        &poll.signature,
    )
}
