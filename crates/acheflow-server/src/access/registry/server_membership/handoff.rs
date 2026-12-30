use super::*;
use acheflow_media_api::server_membership::{DirectoryHandoffStatus, TransferDirectory};
use std::time::Duration;
use tokio::time::Instant;

const READY_FOR: Duration = Duration::from_secs(20);

#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::access) struct ReadyDirectory {
    pub network_id: String,
    pub roster_revision: u64,
    pub replica_digest: String,
    pub successor_key: [u8; 32],
}

const CHALLENGE_MS: u64 = 10_000;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::access) struct HandoffChallenge {
    claims: ChallengeClaims,
    authority: DirectoryAttestation,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ChallengeClaims {
    successor_id: String,
    nonce: String,
    expires_at_ms: u64,
    ready: ReadyDirectory,
}

impl ChallengeClaims {
    fn bytes(&self, domain: &'static str) -> Result<Vec<u8>> {
        serde_json::to_vec(&(domain, self)).map_err(|_| unavailable())
    }

    fn alive(&self, now: u64) -> bool {
        now < self.expires_at_ms && self.expires_at_ms <= now.saturating_add(CHALLENGE_MS + 5_000)
    }
}

pub(in crate::access) enum TransferCheck {
    Committed(DirectoryHandoffStatus),
    Candidate {
        url: String,
        challenge: HandoffChallenge,
    },
}

pub(in crate::access::registry) struct ReadyAnchor {
    directory: ReadyDirectory,
    expires: Instant,
}

#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::access) struct SignedHandoff {
    pub claims: HandoffClaims,
    authority: DirectoryAttestation,
}

#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::access) struct HandoffClaims {
    pub network_id: String,
    pub previous_coordinator: String,
    pub previous_revision: u64,
    pub successor_id: String,
    pub successor_url: String,
    pub successor_key: [u8; 32],
    replica_digest: String,
}

impl HandoffClaims {
    fn signed_bytes(&self) -> Result<Vec<u8>> {
        serde_json::to_vec(&("acheflow-directory-handoff-v1", self)).map_err(|_| unavailable())
    }

    pub(in crate::access) fn status(&self) -> DirectoryHandoffStatus {
        DirectoryHandoffStatus {
            successor_id: self.successor_id.clone(),
            directory_revision: self.previous_revision.saturating_add(1),
        }
    }
}

impl Membership {
    pub(super) fn valid_frozen_handoff(&self, local: &str, transfer: &SignedHandoff) -> bool {
        let check = || {
            let private = self
                .directory_signing_key
                .as_ref()
                .ok_or_else(unavailable)?;
            let roster = self.snapshot(local);
            let claims = &transfer.claims;
            if claims.previous_coordinator != local
                || claims.network_id != roster.network_id()
                || claims.previous_revision != roster.revision
                || claims.successor_id == local
                || roster.anchors.get(&claims.successor_id) != Some(&claims.successor_url)
                || !directory_replica::DirectoryReplica::from_membership(self, local)
                    .matches_signed_handoff_digest(&claims.replica_digest)?
            {
                return Err(invalid());
            }
            directory_authority::verify_message(
                &directory_authority::public_key(private)?,
                &transfer.authority,
                &claims.signed_bytes()?,
            )
        };
        check().is_ok()
    }
}

impl Registry {
    pub(in crate::access) fn ready_directory(
        &self,
    ) -> Result<Option<(String, String, ReadyDirectory)>> {
        let mut inner = self.inner.lock().map_err(|_| unavailable())?;
        let mut next = inner.disk.clone();
        let Some(upstream) = next
            .server_membership
            .upstream
            .as_mut()
            .filter(|upstream| !upstream.revoked && upstream.directory_authority_key.is_some())
        else {
            return Ok(None);
        };
        let Some(replica) = upstream
            .directory_replica
            .as_ref()
            .filter(|replica| replica.matches(upstream))
        else {
            return Ok(None);
        };
        let digest = replica.digest()?;
        let network_id = replica.roster.network_id().to_owned();
        let roster_revision = replica.roster.revision;
        let endpoint = upstream.endpoint.clone();
        let token = upstream.token.clone();
        let private = match upstream.successor_signing_key {
            Some(key) => key,
            None => {
                let key = directory_authority::generate_key()?;
                upstream.successor_signing_key = Some(key);
                persist(&self.path, &next)?;
                inner.disk = next;
                key
            }
        };
        let successor_key = directory_authority::public_key(&private)?;
        Ok(Some((
            endpoint,
            token,
            ReadyDirectory {
                network_id,
                roster_revision,
                replica_digest: digest,
                successor_key,
            },
        )))
    }

    pub(in crate::access) fn record_ready_directory(
        &self,
        token: &str,
        ready: ReadyDirectory,
    ) -> Result<()> {
        let mut inner = self.inner.lock().map_err(|_| unavailable())?;
        let membership = &inner.disk.server_membership;
        membership.allow_coordination()?;
        let peer = membership.authenticated_peer(token)?;
        if !membership.anchors.contains_key(&peer.id) {
            return Err(forbidden());
        }
        let local = &inner.disk.server_id;
        let replica = directory_replica::DirectoryReplica::from_membership(membership, local);
        if ready.network_id != replica.roster.network_id()
            || ready.roster_revision != replica.roster.revision
            || ready.replica_digest != replica.digest()?
        {
            return Err(Error(409, "Anchor directory replica is not current."));
        }
        let id = peer.id.clone();
        let now = Instant::now();
        inner
            .handoff_readiness
            .retain(|_, entry| entry.expires > now);
        inner.handoff_readiness.insert(
            id,
            ReadyAnchor {
                directory: ready,
                expires: now + READY_FOR,
            },
        );
        Ok(())
    }

    pub(in crate::access) fn prepare_directory_transfer(
        &self,
        actor: &Session,
        request: &TransferDirectory,
        now: u64,
    ) -> Result<TransferCheck> {
        let inner = self.inner.lock().map_err(|_| unavailable())?;
        inner.disk.administrator(actor, now)?;
        let membership = &inner.disk.server_membership;
        if let Some(saved) = &membership.directory_handoff
            && saved.claims.successor_id == request.successor_id
            && saved.claims.previous_revision == request.expected_revision
        {
            return Ok(TransferCheck::Committed(saved.claims.status()));
        }
        membership.allow_legacy_directory_writes()?;
        let replica =
            directory_replica::DirectoryReplica::from_membership(membership, &inner.disk.server_id);
        let ready = ready_for_transfer(&inner, &replica, request)?;
        let url = membership
            .anchors
            .get(&request.successor_id)
            .ok_or_else(invalid)?
            .clone();
        let claims = ChallengeClaims {
            successor_id: request.successor_id.clone(),
            nonce: random(16)?,
            expires_at_ms: now.saturating_add(CHALLENGE_MS),
            ready: ready.clone(),
        };
        let authority = membership
            .sign_directory_message(&claims.bytes("acheflow-directory-readiness-challenge-v1")?)?;
        Ok(TransferCheck::Candidate {
            url,
            challenge: HandoffChallenge { claims, authority },
        })
    }

    pub(in crate::access) fn answer_directory_challenge(
        &self,
        challenge: HandoffChallenge,
        now: u64,
    ) -> Result<DirectoryAttestation> {
        let inner = self.inner.lock().map_err(|_| unavailable())?;
        let claims = &challenge.claims;
        if claims.successor_id != inner.disk.server_id || !claims.alive(now) {
            return Err(invalid());
        }
        let upstream = inner
            .disk
            .server_membership
            .upstream
            .as_ref()
            .filter(|upstream| !upstream.revoked)
            .ok_or_else(invalid)?;
        let authority = upstream
            .directory_authority_key
            .as_ref()
            .ok_or_else(invalid)?;
        directory_authority::verify_message(
            authority,
            &challenge.authority,
            &claims.bytes("acheflow-directory-readiness-challenge-v1")?,
        )?;
        let replica = upstream
            .directory_replica
            .as_ref()
            .filter(|replica| replica.matches(upstream))
            .ok_or_else(invalid)?;
        let key = upstream
            .successor_signing_key
            .as_ref()
            .ok_or_else(invalid)?;
        if claims.ready.network_id != replica.roster.network_id()
            || claims.ready.roster_revision != replica.roster.revision
            || claims.ready.replica_digest != replica.digest()?
            || claims.ready.successor_key != directory_authority::public_key(key)?
        {
            return Err(invalid());
        }
        directory_authority::sign_with(
            key,
            &claims.bytes("acheflow-directory-readiness-response-v1")?,
        )
    }

    pub(in crate::access) fn transfer_directory(
        &self,
        actor: &Session,
        request: TransferDirectory,
        challenge: HandoffChallenge,
        answer: DirectoryAttestation,
        now: u64,
    ) -> Result<DirectoryHandoffStatus> {
        let mut inner = self.inner.lock().map_err(|_| unavailable())?;
        inner.disk.administrator(actor, now)?;
        let membership = &inner.disk.server_membership;
        let local = &inner.disk.server_id;
        if let Some(saved) = &membership.directory_handoff
            && saved.claims.successor_id == request.successor_id
            && saved.claims.previous_revision == request.expected_revision
        {
            return Ok(saved.claims.status());
        }
        membership.allow_legacy_directory_writes()?;
        let replica = directory_replica::DirectoryReplica::from_membership(membership, local);
        let ready = ready_for_transfer(&inner, &replica, &request)?;
        if challenge.claims.successor_id != request.successor_id
            || &challenge.claims.ready != ready
            || !challenge.claims.alive(now)
        {
            return Err(invalid());
        }
        let local_key = membership
            .directory_signing_key
            .as_ref()
            .ok_or_else(invalid)?;
        directory_authority::verify_message(
            &directory_authority::public_key(local_key)?,
            &challenge.authority,
            &challenge
                .claims
                .bytes("acheflow-directory-readiness-challenge-v1")?,
        )?;
        directory_authority::verify_message(
            &ready.successor_key,
            &answer,
            &challenge
                .claims
                .bytes("acheflow-directory-readiness-response-v1")?,
        )?;
        let successor_url = membership
            .anchors
            .get(&request.successor_id)
            .ok_or_else(invalid)?
            .clone();
        let claims = HandoffClaims {
            network_id: replica.roster.network_id().into(),
            previous_coordinator: local.clone(),
            previous_revision: replica.roster.revision,
            successor_id: request.successor_id,
            successor_url,
            successor_key: ready.successor_key,
            replica_digest: ready.replica_digest.clone(),
        };
        let status = claims.status();
        let authority = membership.sign_directory_message(&claims.signed_bytes()?)?;
        let mut next = inner.disk.clone();
        next.server_membership.directory_handoff = Some(SignedHandoff { claims, authority });
        persist(&self.path, &next)?;
        inner.disk = next;
        Ok(status)
    }

    pub(in crate::access) fn handoff_for_peer(&self, token: &str) -> Result<Option<SignedHandoff>> {
        let inner = self.inner.lock().map_err(|_| unavailable())?;
        let membership = &inner.disk.server_membership;
        if membership.directory_handoff.is_some() {
            membership.authenticated_peer(token)?;
        }
        Ok(membership.directory_handoff.clone())
    }
}

fn ready_for_transfer<'a>(
    inner: &'a Inner,
    replica: &directory_replica::DirectoryReplica,
    request: &TransferDirectory,
) -> Result<&'a ReadyDirectory> {
    if request.expected_revision != replica.roster.revision || replica.roster.revision == u64::MAX {
        return Err(Error(409, "Network directory revision changed."));
    }
    let digest = replica.digest()?;
    inner
        .handoff_readiness
        .get(&request.successor_id)
        .filter(|entry| {
            entry.expires > Instant::now()
                && entry.directory.network_id == replica.roster.network_id()
                && entry.directory.roster_revision == replica.roster.revision
                && entry.directory.replica_digest == digest
        })
        .map(|entry| &entry.directory)
        .ok_or(Error(
            409,
            "The selected anchor has not confirmed the current directory replica.",
        ))
}

fn invalid() -> Error {
    Error(409, "Invalid network directory handoff.")
}

impl SignedHandoff {
    fn verify_from(
        &self,
        network: &str,
        previous: &str,
        minimum_revision: u64,
        authority: &[u8; 32],
    ) -> Result<()> {
        let claims = &self.claims;
        if network != claims.network_id
            || previous != claims.previous_coordinator
            || minimum_revision > claims.previous_revision
            || claims.previous_revision == u64::MAX
            || claims.successor_id == claims.previous_coordinator
            || !hexadecimal(&claims.successor_id, 32)
            || !hexadecimal(&claims.replica_digest, 64)
            || normalize_anchor(&claims.successor_url).as_deref().ok()
                != Some(claims.successor_url.as_str())
        {
            return Err(invalid());
        }
        directory_authority::verify_message(authority, &self.authority, &claims.signed_bytes()?)
    }

    pub(in crate::access) fn verify_next(&self, next: &Self) -> Result<()> {
        next.verify_from(
            &self.claims.network_id,
            &self.claims.successor_id,
            self.claims.previous_revision.saturating_add(1),
            &self.claims.successor_key,
        )
    }
}

fn verify_handoff(
    upstream: &upstream::Upstream,
    token: &str,
    transfer: &SignedHandoff,
) -> Result<()> {
    let roster = upstream.roster.as_ref().ok_or_else(invalid)?;
    let key = upstream
        .directory_authority_key
        .as_ref()
        .ok_or_else(invalid)?;
    if upstream.revoked || upstream.token != token {
        return Err(invalid());
    }
    transfer.verify_from(
        roster.network_id(),
        &roster.coordinator_id,
        roster.revision,
        key,
    )
}

impl Registry {
    pub(in crate::access) fn confirm_directory_handoff(
        &self,
        token: &str,
        transfer: &SignedHandoff,
    ) -> Result<()> {
        let inner = self.inner.lock().map_err(|_| unavailable())?;
        let upstream = inner
            .disk
            .server_membership
            .upstream
            .as_ref()
            .ok_or_else(invalid)?;
        verify_handoff(upstream, token, transfer)
    }

    pub(in crate::access) fn activate_directory_handoff(
        &self,
        token: &str,
        transfer: &SignedHandoff,
    ) -> Result<()> {
        let mut inner = self.inner.lock().map_err(|_| unavailable())?;
        let local = &inner.disk.server_id;
        let claims = &transfer.claims;
        if local != &claims.successor_id {
            return Err(invalid());
        }
        let upstream = inner
            .disk
            .server_membership
            .upstream
            .as_ref()
            .ok_or_else(invalid)?;
        verify_handoff(upstream, token, transfer)?;
        let replica = upstream
            .directory_replica
            .as_ref()
            .filter(|replica| {
                replica.matches(upstream)
                    && replica.roster.revision == claims.previous_revision
                    && replica.roster.anchors.get(local) == Some(&claims.successor_url)
            })
            .ok_or_else(invalid)?;
        let signing_key = upstream.successor_signing_key.ok_or_else(invalid)?;
        if !replica.matches_signed_handoff_digest(&claims.replica_digest)?
            || directory_authority::public_key(&signing_key)? != claims.successor_key
        {
            return Err(invalid());
        }
        let peers = replica
            .roster
            .members
            .iter()
            .filter(|member| &member.id != local)
            .map(|member| {
                let token_hash = replica
                    .credentials
                    .get(&member.id)
                    .ok_or_else(invalid)?
                    .clone();
                Ok(Peer {
                    member: member.clone(),
                    token_hash,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let mut anchors = replica.roster.anchors.clone();
        anchors.remove(&claims.previous_coordinator);
        let mut quorum_keys = replica.roster.quorum_keys.clone();
        quorum_keys.remove(&claims.previous_coordinator);
        let mut quorum_agreement_keys = replica.roster.quorum_agreement_keys.clone();
        quorum_agreement_keys.remove(&claims.previous_coordinator);
        let mut next = inner.disk.clone();
        next.server_membership = Membership {
            revision: claims.previous_revision + 1,
            network_id: Some(claims.network_id.clone()),
            directory_signing_key: Some(signing_key),
            peers,
            anchors,
            quorum_keys,
            quorum_agreement_keys,
            workspace_voters: replica.workspace_voters.clone(),
            directory_voters: replica.roster.directory_voters.clone(),
            directory_quorum_active: replica.roster.directory_quorum_active,
            directory_writes_sealed: replica.roster.directory_writes_sealed,
            directory_learners: replica.roster.directory_learners.clone(),
            directory_voter_change: replica.roster.directory_voter_change.clone(),
            directory_voter_history: replica.roster.directory_voter_history.clone(),
            ..Default::default()
        };
        next.server_membership.validate(local)?;
        persist(&self.path, &next)?;
        inner.disk = next;
        inner.discovery = Discovery::default();
        inner.collectors = Collectors::after_open(true);
        inner.handoff_readiness.clear();
        Ok(())
    }

    pub(in crate::access) fn follow_directory_handoff(
        &self,
        token: &str,
        transfers: &[SignedHandoff],
        snapshot: acheflow_media_api::server_membership::PeerSnapshot,
    ) -> Result<()> {
        let mut inner = self.inner.lock().map_err(|_| unavailable())?;
        let local = &inner.disk.server_id;
        let upstream = inner
            .disk
            .server_membership
            .upstream
            .as_ref()
            .ok_or_else(invalid)?;
        verify_handoff(upstream, token, transfers.first().ok_or_else(invalid)?)?;
        for pair in transfers.windows(2) {
            pair[0].verify_next(&pair[1])?;
        }
        let claims = &transfers.last().ok_or_else(invalid)?.claims;
        let mut roster = snapshot.roster;
        roster.normalize_network_id();
        if local == &claims.successor_id
            || roster.coordinator_id != claims.successor_id
            || roster.network_id() != claims.network_id
            || roster.revision <= claims.previous_revision
            || !upstream::valid_roster(&roster, local)
            || !workspace_voters::valid_configs(&snapshot.workspace_voters)
            || upstream
                .roster
                .as_ref()
                .is_some_and(|current| !directory_voters::follows(current, &roster))
        {
            return Err(invalid());
        }
        directory_authority::verify_directory(
            Some(claims.successor_key),
            snapshot.directory_authority.clone(),
            &roster,
            &snapshot.workspace_voters,
        )?;
        let saved_project = snapshot.saved_project.filter(upstream::valid_project);
        let mut next = inner.disk.clone();
        next.server_membership.upstream = Some(upstream::Upstream {
            endpoint: claims.successor_url.clone(),
            token: token.to_owned(),
            roster: Some(roster),
            revoked: false,
            saved_project,
            executor_rules: None,
            workspace_voters: snapshot.workspace_voters,
            directory_replica: None,
            directory_authority_key: Some(claims.successor_key),
            directory_attestation: snapshot.directory_authority,
            successor_signing_key: None,
            recovery_cursor: None,
            managed_roles: None,
        });
        next.server_membership.validate(local)?;
        persist(&self.path, &next)?;
        inner.disk = next;
        inner.discovery = Discovery::default();
        Ok(())
    }
}
