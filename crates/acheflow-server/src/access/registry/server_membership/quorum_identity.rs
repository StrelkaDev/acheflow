use super::{directory_authority, *};
use crate::quorum::relay::QuorumGroup;
use acheflow_media_api::server_membership::{QuorumAgreement, QuorumVoters};
use openssl::pkey::{Id, PKey, Private};

mod replication;

pub(in crate::access) fn new_agreement_key() -> Result<[u8; 32]> {
    PKey::generate_x25519()
        .and_then(|key| key.raw_private_key())
        .ok()
        .and_then(|key| key.try_into().ok())
        .ok_or_else(unavailable)
}

fn agreement_key(disk: &Disk) -> Result<PKey<Private>> {
    let private = disk.quorum_agreement_key.as_ref().ok_or_else(unavailable)?;
    PKey::private_key_from_raw_bytes(private, Id::X25519).map_err(|_| unavailable())
}

pub(super) fn agreement_public(disk: &Disk) -> Result<[u8; 32]> {
    agreement_key(disk)?
        .raw_public_key()
        .ok()
        .and_then(|key| key.try_into().ok())
        .ok_or_else(unavailable)
}

pub(super) fn valid_agreement_keys(
    keys: &BTreeMap<String, [u8; 32]>,
    signing: &BTreeMap<String, [u8; 32]>,
) -> bool {
    let mut distinct = BTreeSet::new();
    keys.iter().all(|(id, key)| {
        signing.contains_key(id) && valid_agreement_key(key) && distinct.insert(key)
    })
}

fn valid_agreement_key(key: &[u8; 32]) -> bool {
    *key != [0; 32] && key[31] & 0x80 == 0
}

fn agreement_bytes(network: &str, server: &str, key: &[u8; 32]) -> Result<Vec<u8>> {
    serde_json::to_vec(&("acheflow-quorum-key-agreement-v1", network, server, key))
        .map_err(|_| unavailable())
}

pub(in crate::access) fn verify_relay_signature(
    key: &[u8; 32],
    proof: &DirectoryAttestation,
    bytes: &[u8],
) -> Result<()> {
    directory_authority::verify_message(key, proof, bytes)
        .map_err(|_| Error(403, "Invalid quorum relay signature."))
}

pub(super) fn valid_keys(
    keys: &BTreeMap<String, [u8; 32]>,
    coordinator: &str,
    member: impl Fn(&str) -> bool,
) -> bool {
    let mut distinct = BTreeSet::new();
    keys.iter().all(|(id, key)| {
        (id == coordinator || member(id)) && *key != [0; 32] && distinct.insert(key)
    })
}

fn registration_bytes(network: &str, server: &str) -> Result<Vec<u8>> {
    serde_json::to_vec(&("acheflow-quorum-key-registration-v1", network, server))
        .map_err(|_| unavailable())
}

impl Registry {
    pub(in crate::access) fn workspace_group(&self, workspace: &str) -> Option<QuorumGroup> {
        let inner = self.inner.lock().ok()?;
        let membership = &inner.disk.server_membership;
        let (network_id, voters) = if let Some(upstream) = &membership.upstream {
            (
                upstream.roster.as_ref()?.network_id(),
                upstream.workspace_configuration(workspace)?,
            )
        } else {
            (
                membership
                    .network_id
                    .as_deref()
                    .unwrap_or(&inner.disk.server_id),
                membership.workspace_voters.get(workspace)?,
            )
        };
        Some(QuorumGroup {
            network_id: network_id.to_owned(),
            workspace_id: Some(workspace.to_owned()),
            voters_revision: if voters.revision == 1 {
                0
            } else {
                voters.revision
            },
        })
    }

    pub(in crate::access) fn quorum_routing(
        &self,
        group: &QuorumGroup,
    ) -> Result<(ServerRoster, QuorumVoters)> {
        let inner = self.inner.lock().map_err(|_| unavailable())?;
        quorum_routing_for(&inner.disk, group)
    }

    pub(in crate::access) fn sign_quorum_message(
        &self,
        expected_key: &[u8; 32],
        bytes: &[u8],
    ) -> Result<DirectoryAttestation> {
        let inner = self.inner.lock().map_err(|_| unavailable())?;
        let private = inner
            .disk
            .quorum_signing_key
            .as_ref()
            .ok_or_else(unavailable)?;
        let proof = directory_authority::sign_with(private, bytes)?;
        if &proof.public_key != expected_key {
            return Err(Error(
                409,
                "Local quorum key differs from the registered identity.",
            ));
        }
        Ok(proof)
    }

    /// A legacy roster can omit keys. Once the local key appears in an
    /// authenticated roster, discovery needs no further registration proofs.
    pub(in crate::access) fn quorum_registration(
        &self,
        bearer: &str,
    ) -> Result<Option<DirectoryAttestation>> {
        let inner = self.inner.lock().map_err(|_| unavailable())?;
        let local = &inner.disk.server_id;
        let Some(roster) = inner
            .disk
            .server_membership
            .upstream
            .as_ref()
            .filter(|upstream| !upstream.revoked && upstream.token == bearer)
            .and_then(|upstream| upstream.roster.as_ref())
        else {
            return Ok(None);
        };
        let private = inner
            .disk
            .quorum_signing_key
            .as_ref()
            .ok_or_else(unavailable)?;
        if roster.quorum_keys.get(local) == Some(&directory_authority::public_key(private)?) {
            return Ok(None);
        }
        directory_authority::sign_with(private, &registration_bytes(roster.network_id(), local)?)
            .map(Some)
    }

    pub(in crate::access) fn quorum_agreement(
        &self,
        bearer: &str,
    ) -> Result<Option<QuorumAgreement>> {
        let inner = self.inner.lock().map_err(|_| unavailable())?;
        let local = &inner.disk.server_id;
        let Some(roster) = inner
            .disk
            .server_membership
            .upstream
            .as_ref()
            .filter(|upstream| !upstream.revoked && upstream.token == bearer)
            .and_then(|upstream| upstream.roster.as_ref())
        else {
            return Ok(None);
        };
        let key = agreement_public(&inner.disk)?;
        if roster.quorum_agreement_keys.get(local) == Some(&key) {
            return Ok(None);
        }
        let private = inner
            .disk
            .quorum_signing_key
            .as_ref()
            .ok_or_else(unavailable)?;
        let proof = directory_authority::sign_with(
            private,
            &agreement_bytes(roster.network_id(), local, &key)?,
        )?;
        Ok(Some(QuorumAgreement { key, proof }))
    }
}

pub(super) fn register_quorum_key(
    disk: &mut Disk,
    peer: &str,
    proof: DirectoryAttestation,
) -> Result<bool> {
    let invalid = || Error(403, "Invalid quorum identity proof.");
    let membership = &mut disk.server_membership;
    let network = membership.network_id.as_deref().unwrap_or(&disk.server_id);
    if proof.public_key == [0; 32] {
        return Err(invalid());
    }
    if let Some(key) = membership.quorum_keys.get(peer)
        && key != &proof.public_key
    {
        return Err(Error(
            409,
            "Quorum identity is already registered for this server.",
        ));
    }
    directory_authority::verify_message(
        &proof.public_key,
        &proof,
        &registration_bytes(network, peer)?,
    )
    .map_err(|_| invalid())?;
    if membership.quorum_keys.contains_key(peer) {
        return Ok(false);
    }
    let local_key =
        directory_authority::public_key(disk.quorum_signing_key.as_ref().ok_or_else(unavailable)?)?;
    if membership
        .quorum_keys
        .get(&disk.server_id)
        .is_some_and(|key| key != &local_key)
    {
        return Err(Error(
            409,
            "Local quorum key differs from the registered identity.",
        ));
    }
    if local_key == proof.public_key
        || membership
            .quorum_keys
            .values()
            .any(|key| key == &proof.public_key)
    {
        return Err(Error(
            409,
            "Quorum key is already registered to another server.",
        ));
    }
    membership
        .quorum_keys
        .insert(disk.server_id.clone(), local_key);
    membership.quorum_keys.insert(peer.into(), proof.public_key);
    Ok(true)
}

pub(super) fn register_agreement(
    disk: &mut Disk,
    peer: &str,
    agreement: QuorumAgreement,
) -> Result<bool> {
    let invalid = || Error(403, "Invalid quorum agreement proof.");
    let local_key = agreement_public(disk)?;
    let membership = &mut disk.server_membership;
    let network = membership.network_id.as_deref().unwrap_or(&disk.server_id);
    let signing = membership.quorum_keys.get(peer).ok_or_else(invalid)?;
    directory_authority::verify_message(
        signing,
        &agreement.proof,
        &agreement_bytes(network, peer, &agreement.key)?,
    )
    .map_err(|_| invalid())?;
    match membership.quorum_agreement_keys.get(peer) {
        Some(existing) if existing == &agreement.key => return Ok(false),
        Some(_) => {
            return Err(Error(
                409,
                "Quorum agreement key is already registered for this server.",
            ));
        }
        None => {}
    }
    if membership
        .quorum_agreement_keys
        .get(&disk.server_id)
        .is_some_and(|registered| registered != &local_key)
        || !valid_agreement_key(&agreement.key)
        || agreement.key == local_key
        || membership
            .quorum_agreement_keys
            .values()
            .any(|key| key == &agreement.key)
    {
        return Err(invalid());
    }
    membership
        .quorum_agreement_keys
        .insert(disk.server_id.clone(), local_key);
    membership
        .quorum_agreement_keys
        .insert(peer.into(), agreement.key);
    Ok(true)
}

fn quorum_routing_for(disk: &Disk, group: &QuorumGroup) -> Result<(ServerRoster, QuorumVoters)> {
    let membership = &disk.server_membership;
    let roster = membership
        .routing_roster(&disk.server_id)
        .filter(|roster| roster.network_id() == group.network_id)
        .ok_or(Error(409, "Quorum network is not available."))?;
    let upstream = membership.upstream.as_ref();
    if upstream.is_some_and(|upstream| upstream.directory_authority_key.is_none()) {
        return Err(Error(409, "Quorum directory has not been authenticated."));
    }
    let voters = match (group.workspace_id.as_deref(), upstream) {
        (Some(workspace), Some(upstream)) => upstream.workspace_configuration(workspace),
        (Some(workspace), None) => membership.workspace_voters.get(workspace),
        (None, _) => roster.directory_voters.as_ref(),
    }
    .filter(|voters| voters.revision == group.bootstrap_revision())
    .cloned()
    .ok_or(Error(409, "Quorum voting configuration is not available."))?;
    Ok((roster, voters))
}
