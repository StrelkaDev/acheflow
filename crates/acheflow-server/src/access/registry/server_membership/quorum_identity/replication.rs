use super::*;
use crate::access::Access;
use crate::packet_crypto;
use crate::quorum::replication::{Header, ReplicationPeer, SealedFrame, signing_bytes};
use std::io;

const DOMAIN: &[u8] = b"acheflow-quorum-replication-v1";

impl ReplicationPeer for Access {
    fn seal_frame(&self, header: Header, data: &[u8]) -> io::Result<SealedFrame> {
        let _workspace = self.replication_workspace(&header.group)?;
        let disk = self
            .registry
            .inner
            .lock()
            .map_err(|_| to_io(unavailable()))?;
        let disk = &disk.disk;
        let context =
            keys(disk, &header, &header.sender_id, &header.recipient_id).map_err(to_io)?;
        if !header.valid_at(data.len(), crate::control::now_ms()) {
            return Err(to_io(invalid()));
        }
        let aad = serde_json::to_vec(&header)?;
        let key = packet_crypto::shared_key(
            &agreement_key(disk).map_err(to_io)?,
            &context.remote,
            DOMAIN,
            &aad,
        )
        .map_err(io::Error::other)?;
        let packet_crypto::Ciphertext {
            nonce,
            tag,
            bytes: ciphertext,
        } = packet_crypto::seal(&key, &aad, data).map_err(io::Error::other)?;
        let private = disk
            .quorum_signing_key
            .as_ref()
            .ok_or_else(|| to_io(unavailable()))?;
        let signed = signing_bytes(&header, &nonce, &tag, &ciphertext)?;
        let proof = directory_authority::sign_with(private, &signed).map_err(to_io)?;
        if proof.public_key != context.local_signing {
            return Err(to_io(forbidden()));
        }
        Ok(SealedFrame {
            header,
            nonce,
            tag,
            ciphertext,
            proof,
        })
    }

    fn open_frame(&self, expected: &QuorumGroup, frame: &SealedFrame) -> io::Result<Vec<u8>> {
        let _workspace = self.replication_workspace(expected)?;
        let header = &frame.header;
        if &header.group != expected
            || !header.valid_at(frame.ciphertext.len(), crate::control::now_ms())
        {
            return Err(to_io(invalid()));
        }
        let disk = self
            .registry
            .inner
            .lock()
            .map_err(|_| to_io(unavailable()))?;
        let disk = &disk.disk;
        let context =
            keys(disk, header, &header.recipient_id, &header.sender_id).map_err(to_io)?;
        let signed = signing_bytes(header, &frame.nonce, &frame.tag, &frame.ciphertext)?;
        directory_authority::verify_message(&context.remote_signing, &frame.proof, &signed)
            .map_err(|_| to_io(invalid()))?;
        let aad = serde_json::to_vec(header)?;
        let key = packet_crypto::shared_key(
            &agreement_key(disk).map_err(to_io)?,
            &context.remote,
            DOMAIN,
            &aad,
        )
        .map_err(|_| to_io(invalid()))?;
        packet_crypto::open(&key, &aad, &frame.nonce, &frame.tag, &frame.ciphertext)
            .map_err(|_| to_io(invalid()))
    }
}

impl Access {
    fn replication_workspace(
        &self,
        group: &QuorumGroup,
    ) -> io::Result<Option<std::sync::RwLockReadGuard<'_, Option<acheflow_media_api::workspace::Workspace>>>>
    {
        let Some(workspace_id) = group.workspace_id.as_deref() else {
            return Ok(None);
        };
        let workspace = self
            .host
            .runtime
            .workspace
            .read()
            .map_err(|_| to_io(unavailable()))?;
        if workspace
            .as_ref()
            .is_none_or(|active| active.id != workspace_id)
        {
            return Err(to_io(forbidden()));
        }
        Ok(Some(workspace))
    }
}

struct Keys {
    remote: [u8; 32],
    local_signing: [u8; 32],
    remote_signing: [u8; 32],
}

fn keys(disk: &Disk, header: &Header, local: &str, remote: &str) -> Result<Keys> {
    if local != disk.server_id || local == remote {
        return Err(forbidden());
    }
    let group = &header.group;
    let (roster, voters) = quorum_routing_for(disk, group)?;
    if !header.route_allowed(
        |id| group.permits_voter(&roster, &voters, id),
        |id| group.active_learner(&roster, id).is_some(),
    ) {
        return Err(forbidden());
    }
    if roster.quorum_agreement_keys.get(local) != Some(&agreement_public(disk)?) {
        return Err(forbidden());
    }
    Ok(Keys {
        remote: *roster
            .quorum_agreement_keys
            .get(remote)
            .ok_or_else(forbidden)?,
        local_signing: *roster.quorum_keys.get(local).ok_or_else(forbidden)?,
        remote_signing: *roster.quorum_keys.get(remote).ok_or_else(forbidden)?,
    })
}

fn invalid() -> Error {
    Error(400, "Invalid quorum replication frame.")
}

fn to_io(error: Error) -> io::Error {
    let kind = match error.status() {
        400 => io::ErrorKind::InvalidData,
        403 | 409 => io::ErrorKind::PermissionDenied,
        _ => io::ErrorKind::Other,
    };
    io::Error::new(kind, error.1)
}
