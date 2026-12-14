use super::*;
use openssl::{
    pkey::{Id, PKey},
    sign::{Signer, Verifier},
};

pub(in crate::access::registry) fn generate_key() -> Result<[u8; 32]> {
    PKey::generate_ed25519()
        .and_then(|key| key.raw_private_key())
        .ok()
        .and_then(|key| key.try_into().ok())
        .ok_or_else(unavailable)
}

fn signed_bytes(
    roster: &ServerRoster,
    voters: &BTreeMap<String, WorkspaceVoters>,
) -> Result<Vec<u8>> {
    serde_json::to_vec(&("acheflow-network-directory-v1", roster, voters))
        .map_err(|_| unavailable())
}

pub(super) fn public_key(private: &[u8; 32]) -> Result<[u8; 32]> {
    PKey::private_key_from_raw_bytes(private, Id::ED25519)
        .and_then(|key| key.raw_public_key())
        .ok()
        .and_then(|key| key.try_into().ok())
        .ok_or_else(unavailable)
}

impl Membership {
    pub(super) fn attest_directory(&self, roster: &ServerRoster) -> Result<DirectoryAttestation> {
        self.sign_directory_message(&signed_bytes(roster, &self.workspace_voters)?)
    }

    pub(super) fn sign_directory_message(&self, payload: &[u8]) -> Result<DirectoryAttestation> {
        let private = self
            .directory_signing_key
            .as_ref()
            .ok_or_else(unavailable)?;
        sign_with(private, payload)
    }
}

pub(super) fn sign_with(private: &[u8; 32], payload: &[u8]) -> Result<DirectoryAttestation> {
    let key = PKey::private_key_from_raw_bytes(private, Id::ED25519).map_err(|_| unavailable())?;
    let signature = Signer::new_without_digest(&key)
        .and_then(|mut signer| signer.sign_oneshot_to_vec(payload))
        .map_err(|_| unavailable())?;
    Ok(DirectoryAttestation {
        public_key: public_key(private)?,
        signature,
    })
}

pub(super) fn verify_message(
    pinned: &[u8; 32],
    attestation: &DirectoryAttestation,
    payload: &[u8],
) -> Result<()> {
    let invalid = || Error(502, "Coordinator directory signature is invalid.");
    if pinned != &attestation.public_key || attestation.signature.len() != 64 {
        return Err(invalid());
    }
    let key = PKey::public_key_from_raw_bytes(&attestation.public_key, Id::ED25519)
        .map_err(|_| invalid())?;
    let verified = Verifier::new_without_digest(&key)
        .and_then(|mut verifier| verifier.verify_oneshot(&attestation.signature, payload))
        .map_err(|_| invalid())?;
    verified.then_some(()).ok_or_else(invalid)
}

pub(super) fn verify_directory(
    pinned: Option<[u8; 32]>,
    attestation: Option<DirectoryAttestation>,
    roster: &ServerRoster,
    voters: &BTreeMap<String, WorkspaceVoters>,
) -> Result<Option<[u8; 32]>> {
    let Some(attestation) = attestation else {
        return if pinned.is_none() && roster.directory_voters.is_none() {
            Ok(None)
        } else {
            Err(Error(502, "Coordinator directory signature is invalid."))
        };
    };
    let key = pinned.unwrap_or(attestation.public_key);
    verify_message(&key, &attestation, &signed_bytes(roster, voters)?)?;
    Ok(Some(key))
}
