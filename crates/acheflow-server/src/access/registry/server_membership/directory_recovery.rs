use super::{directory_checkpoint::DirectoryCheckpoint, *};
use crate::quorum::relay::QuorumNode;

pub(in crate::access) fn base_voters(checkpoint: &DirectoryCheckpoint) -> Option<&DirectoryVoters> {
    let roster = &checkpoint.roster;
    roster
        .directory_voter_history
        .last()
        .map(|commit| &commit.voters)
        .or(roster.directory_voters.as_ref())
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::access) struct VoterAuthorization {
    pub target: DirectoryVoters,
    pub proofs: BTreeMap<String, DirectoryAttestation>,
}

impl VoterAuthorization {
    fn signing_bytes(
        checkpoint: &DirectoryCheckpoint,
        previous: &DirectoryVoters,
        target: &DirectoryVoters,
    ) -> Result<Vec<u8>> {
        serde_json::to_vec(&(
            "acheflow-directory-voter-authorization-v1",
            checkpoint.digest()?,
            previous,
            target,
        ))
        .map_err(|_| unavailable())
    }

    pub fn verifies(&self, checkpoint: &DirectoryCheckpoint, previous: &DirectoryVoters) -> bool {
        checkpoint.roster.directory_writes_sealed
            && previous.revision.checked_add(1) == Some(self.target.revision)
            && previous.server_ids != self.target.server_ids
            && directory_voters::valid_config(Some(&self.target))
            && self.target.server_ids.iter().all(|id| {
                checkpoint.roster.quorum_keys.contains_key(id)
                    && (checkpoint
                        .roster
                        .directory_voters
                        .as_ref()
                        .is_some_and(|base| base.server_ids.contains(id))
                        || checkpoint.roster.directory_learners.contains_key(id))
            })
            && self.proofs.len() >= previous.majority()
            && self.proofs.iter().all(|(id, proof)| {
                Self::verify_voter(checkpoint, previous, &self.target, id, proof)
            })
    }

    pub fn verify_voter(
        checkpoint: &DirectoryCheckpoint,
        previous: &DirectoryVoters,
        target: &DirectoryVoters,
        voter: &str,
        proof: &DirectoryAttestation,
    ) -> bool {
        previous.server_ids.iter().any(|id| id == voter)
            && checkpoint.roster.quorum_keys.get(voter).is_some_and(|key| {
                Self::signing_bytes(checkpoint, previous, target)
                    .and_then(|bytes| directory_authority::verify_message(key, proof, &bytes))
                    .is_ok()
            })
    }
}

fn authorized_voters<'a>(
    checkpoint: &'a DirectoryCheckpoint,
    authorizations: &'a [VoterAuthorization],
) -> Option<&'a DirectoryVoters> {
    let mut previous = base_voters(checkpoint)?;
    for authorization in authorizations {
        if !authorization.verifies(checkpoint, previous) {
            return None;
        }
        previous = &authorization.target;
    }
    Some(previous)
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::access) struct RecoveryReadiness {
    pub candidate: String,
    pub term: u64,
    checkpoint_digest: String,
    successor_key: [u8; 32],
    voter_proof: DirectoryAttestation,
    successor_proof: DirectoryAttestation,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub voter_authorizations: Vec<VoterAuthorization>,
}

fn signed_bytes(
    candidate: &str,
    term: u64,
    digest: &str,
    key: &[u8; 32],
    authorizations: &[VoterAuthorization],
) -> Result<Vec<u8>> {
    if !authorizations.is_empty() {
        return serde_json::to_vec(&(
            "acheflow-directory-recovery-readiness-v2",
            candidate,
            term,
            digest,
            key,
            authorizations,
        ))
        .map_err(|_| unavailable());
    }
    serde_json::to_vec(&(
        "acheflow-directory-recovery-readiness-v1",
        candidate,
        term,
        digest,
        key,
    ))
    .map_err(|_| unavailable())
}

impl RecoveryReadiness {
    pub fn voters<'a>(
        &'a self,
        checkpoint: &'a DirectoryCheckpoint,
    ) -> Option<&'a DirectoryVoters> {
        authorized_voters(checkpoint, &self.voter_authorizations)
    }

    pub fn verifies(&self, checkpoint: &DirectoryCheckpoint) -> bool {
        let verify = || -> Result<()> {
            let roster = &checkpoint.roster;
            let voters = self.voters(checkpoint).ok_or_else(forbidden)?;
            if !checkpoint.authentic()
                || roster.directory_voter_change.is_some()
                || !roster.anchors.contains_key(&self.candidate)
                || !voters.server_ids.contains(&self.candidate)
                || roster.coordinator_id == self.candidate
                || checkpoint.digest()? != self.checkpoint_digest
            {
                return Err(forbidden());
            }
            let key = roster
                .quorum_keys
                .get(&self.candidate)
                .ok_or_else(forbidden)?;
            let bytes = signed_bytes(
                &self.candidate,
                self.term,
                &self.checkpoint_digest,
                &self.successor_key,
                &self.voter_authorizations,
            )?;
            directory_authority::verify_message(key, &self.voter_proof, &bytes)?;
            directory_authority::verify_message(&self.successor_key, &self.successor_proof, &bytes)
        };
        verify().is_ok()
    }
}

impl Registry {
    pub(in crate::access) fn prepare_directory_recovery(
        &self,
        checkpoint: &DirectoryCheckpoint,
        term: u64,
        authorizations: &[VoterAuthorization],
    ) -> Result<Option<RecoveryReadiness>> {
        let mut inner = self.inner.lock().map_err(|_| unavailable())?;
        let local = &inner.disk.server_id;
        let roster = &checkpoint.roster;
        let Some(upstream) = inner
            .disk
            .server_membership
            .upstream
            .as_ref()
            .filter(|upstream| {
                !upstream.revoked
                    && upstream.directory_authority_key == Some(checkpoint.authority_key())
            })
        else {
            return Ok(None);
        };
        if upstream
            .managed_roles
            .as_ref()
            .is_some_and(|view| view.anchor(roster, local).is_none())
        {
            return Ok(None);
        }
        if !upstream.directory_replica.as_ref().is_some_and(|replica| {
            replica.matches(upstream)
                && &replica.roster == roster
                && replica.workspace_voters == checkpoint.workspace_voters
                && roster.directory_credentials_digest.is_some()
                && replica.valid(local)
        }) {
            return Ok(None);
        }
        let Some(voter_private) = inner.disk.quorum_signing_key.as_ref() else {
            return Ok(None);
        };
        let private = match upstream.successor_signing_key {
            Some(key) => key,
            None => directory_authority::generate_key()?,
        };
        let successor_key = directory_authority::public_key(&private)?;
        let checkpoint_digest = checkpoint.digest()?;
        let bytes = signed_bytes(
            local,
            term,
            &checkpoint_digest,
            &successor_key,
            authorizations,
        )?;
        let ready = RecoveryReadiness {
            candidate: local.clone(),
            term,
            checkpoint_digest,
            successor_key,
            voter_proof: directory_authority::sign_with(voter_private, &bytes)?,
            successor_proof: directory_authority::sign_with(&private, &bytes)?,
            voter_authorizations: authorizations.to_vec(),
        };
        if !ready.verifies(checkpoint) {
            return Ok(None);
        }
        // Persist the key before advertising it, so a restart can still use the
        // key named in the Raft record.
        if upstream.successor_signing_key.is_none() {
            let mut next = inner.disk.clone();
            next.server_membership
                .upstream
                .as_mut()
                .ok_or_else(unavailable)?
                .successor_signing_key = Some(private);
            persist(&self.path, &next)?;
            inner.disk = next;
        }
        Ok(Some(ready))
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::access) struct RecoveryReceipt {
    pub voter: String,
    pub index: u64,
    proof: DirectoryAttestation,
}

impl RecoveryReceipt {
    fn signing_bytes(voter: &str, index: u64, recovery: &RecoveryReadiness) -> Result<Vec<u8>> {
        serde_json::to_vec(&(
            "acheflow-directory-recovery-receipt-v1",
            voter,
            index,
            recovery,
        ))
        .map_err(|_| unavailable())
    }

    pub fn verifies(&self, checkpoint: &DirectoryCheckpoint, recovery: &RecoveryReadiness) -> bool {
        let roster = &checkpoint.roster;
        if !recovery
            .voters(checkpoint)
            .is_some_and(|voters| voters.server_ids.contains(&self.voter))
        {
            return false;
        }
        let Some(key) = roster.quorum_keys.get(&self.voter) else {
            return false;
        };
        Self::signing_bytes(&self.voter, self.index, recovery)
            .and_then(|bytes| directory_authority::verify_message(key, &self.proof, &bytes))
            .is_ok()
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::access) struct RecoveryCertificate {
    pub index: u64,
    pub receipts: Vec<RecoveryReceipt>,
}

impl RecoveryCertificate {
    pub fn verifies(&self, checkpoint: &DirectoryCheckpoint, recovery: &RecoveryReadiness) -> bool {
        recovery.voters(checkpoint).is_some_and(|voters| {
            self.receipts.len() >= voters.majority()
                && self.receipts.len() <= voters.server_ids.len()
        }) && recovery.verifies(checkpoint)
            && self
                .receipts
                .windows(2)
                .all(|pair| pair[0].voter < pair[1].voter)
            && self.receipts.iter().all(|receipt| {
                receipt.index == self.index && receipt.verifies(checkpoint, recovery)
            })
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::access) struct DirectoryRoles {
    pub index: u64,
    pub roles: BTreeMap<String, ServerRole>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub admitted: BTreeMap<String, ServerMember>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub removed: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub anchors: BTreeMap<String, Option<String>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub workspace_voters: BTreeMap<String, WorkspaceVoters>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub network_voter_history: Vec<DirectoryVoterCommit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_voter_change: Option<DirectoryVoters>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub voter_authorizations: Vec<VoterAuthorization>,
}

impl DirectoryRoles {
    pub(in crate::access) fn contains(&self, roster: &ServerRoster, member: &str) -> bool {
        self.admitted.contains_key(member)
            || (!self.removed.contains(member)
                && roster.members.iter().any(|entry| entry.id == member))
    }

    pub(in crate::access) fn member_count(&self, roster: &ServerRoster) -> usize {
        roster.members.len().saturating_sub(self.removed.len()) + self.admitted.len()
    }

    pub(in crate::access) fn anchor<'a>(
        &'a self,
        roster: &'a ServerRoster,
        id: &str,
    ) -> Option<&'a str> {
        match self.anchors.get(id) {
            Some(endpoint) => endpoint.as_deref(),
            None => roster.anchors.get(id).map(String::as_str),
        }
    }

    pub(in crate::access) fn voters_for<'a>(
        &'a self,
        checkpoint: &'a DirectoryCheckpoint,
        workspace: &str,
    ) -> Option<&'a WorkspaceVoters> {
        self.workspace_voters
            .get(workspace)
            .or_else(|| checkpoint.workspace_voters.get(workspace))
    }

    pub(in crate::access) fn network_voters<'a>(
        &'a self,
        roster: &'a ServerRoster,
    ) -> Option<&'a DirectoryVoters> {
        self.network_voter_history
            .last()
            .or_else(|| roster.directory_voter_history.last())
            .map(|commit| &commit.voters)
            .or(roster.directory_voters.as_ref())
    }

    pub(in crate::access) fn valid_voter_target(
        &self,
        roster: &ServerRoster,
        candidate: &str,
        target: &DirectoryVoters,
    ) -> bool {
        target.server_ids.iter().any(|id| id == candidate)
            && directory_voters::valid_config(Some(target))
            && target.server_ids.iter().all(|id| {
                (id == &roster.coordinator_id || self.contains(roster, id))
                    && QuorumNode::from_roster(roster, id).is_some()
                    && (roster
                        .directory_voters
                        .as_ref()
                        .is_some_and(|voters| voters.server_ids.contains(id))
                        || roster.directory_learners.get(id)
                            == QuorumNode::from_roster(roster, id).as_ref())
            })
    }

    pub fn committed_authorizations(&self) -> &[VoterAuthorization] {
        &self.voter_authorizations[..self
            .voter_authorizations
            .len()
            .min(self.network_voter_history.len())]
    }

    pub fn pending_authorized(&self) -> bool {
        self.voter_authorizations
            .get(self.network_voter_history.len())
            .is_some_and(|proof| Some(&proof.target) == self.network_voter_change.as_ref())
    }

    // Before changing membership, collect signatures for the committed intent.
    // Older catalogs can also certify an already applied change using its previous electorate.
    pub fn next_voter_authorization<'a>(
        &'a self,
        checkpoint: &'a DirectoryCheckpoint,
    ) -> Option<(&'a DirectoryVoters, &'a DirectoryVoters)> {
        let next = self.voter_authorizations.len();
        let previous = self
            .voter_authorizations
            .last()
            .map(|proof| &proof.target)
            .or_else(|| base_voters(checkpoint))?;
        let target = self
            .network_voter_history
            .get(next)
            .map(|commit| &commit.voters)
            .or_else(|| {
                (next == self.network_voter_history.len())
                    .then_some(self.network_voter_change.as_ref())
                    .flatten()
            })?;
        Some((previous, target))
    }

    fn follows_network(&self, saved: &Self) -> bool {
        self.voter_authorizations
            .starts_with(&saved.voter_authorizations)
            && self
                .network_voter_history
                .starts_with(&saved.network_voter_history)
            && saved.network_voter_change.as_ref().is_none_or(|pending| {
                self.network_voter_history
                    .get(saved.network_voter_history.len())
                    .map(|commit| &commit.voters)
                    .or(self.network_voter_change.as_ref())
                    == Some(pending)
            })
    }

    fn valid_network(&self, roster: &ServerRoster) -> bool {
        if self.network_voter_history.is_empty() && self.network_voter_change.is_none() {
            return true;
        }
        let mut projected = roster.clone();
        projected
            .directory_voter_history
            .extend(self.network_voter_history.iter().cloned());
        projected.directory_voter_change = self.network_voter_change.clone();
        directory_voters::valid_change(&projected)
            && self.network_voters(roster).is_some_and(|voters| {
                voters
                    .server_ids
                    .iter()
                    .all(|id| id == &roster.coordinator_id || self.contains(roster, id))
            })
            && self.network_voter_change.as_ref().is_none_or(|voters| {
                voters
                    .server_ids
                    .iter()
                    .all(|id| id == &roster.coordinator_id || self.contains(roster, id))
            })
    }

    pub(super) fn valid(&self, roster: &ServerRoster) -> bool {
        roster.directory_writes_sealed
            && self.index > 0
            && self.member_count(roster) <= MAX_MEMBERS
            && self.admitted.iter().all(|(id, member)| {
                id == &member.id && valid_managed_identity(roster, id, &member.name)
            })
            && self.removed.iter().all(|id| {
                roster.members.iter().any(|member| &member.id == id)
                    && self.can_remove_network_member(roster, id)
                    && self.anchor(roster, id).is_none()
            })
            && self.roles.keys().all(|id| self.contains(roster, id))
            && self.anchors.len() <= MAX_MEMBERS + 1
            && self.anchors.iter().all(|(id, url)| {
                (id == &roster.coordinator_id
                    || roster.members.iter().any(|member| &member.id == id))
                    && url.as_ref().is_none_or(|url| {
                        (id == &roster.coordinator_id || self.contains(roster, id))
                            && QuorumNode::from_roster(roster, id).is_some()
                            && normalize_anchor(url)
                                .as_ref()
                                .is_ok_and(|normalized| normalized == url)
                    })
            })
            && workspace_voters::valid_configs(&self.workspace_voters)
            && self.valid_network(roster)
    }

    pub(in crate::access) fn can_remove_network_member(
        &self,
        roster: &ServerRoster,
        id: &str,
    ) -> bool {
        let was_voter = roster
            .directory_voters
            .as_ref()
            .is_some_and(|voters| voters.server_ids.iter().any(|voter| voter == id))
            || roster
                .directory_voter_history
                .iter()
                .chain(&self.network_voter_history)
                .any(|change| change.voters.server_ids.iter().any(|voter| voter == id));
        !self
            .network_voters(roster)
            .is_some_and(|voters| voters.server_ids.iter().any(|voter| voter == id))
            && !self
                .network_voter_change
                .as_ref()
                .or(roster.directory_voter_change.as_ref())
                .is_some_and(|voters| voters.server_ids.iter().any(|voter| voter == id))
            && (!roster.directory_learners.contains_key(id) || was_voter)
    }

    pub(super) fn apply(&self, roster: &mut ServerRoster) {
        roster
            .members
            .retain(|member| !self.removed.contains(&member.id));
        roster.members.extend(self.admitted.values().cloned());
        for (id, endpoint) in &self.anchors {
            if let Some(endpoint) = endpoint {
                roster.anchors.insert(id.clone(), endpoint.clone());
            } else {
                roster.anchors.remove(id);
            }
        }
        roster
            .directory_voter_history
            .extend(self.network_voter_history.iter().cloned());
        if self.network_voter_change.is_some() {
            roster.directory_voter_change = self.network_voter_change.clone();
        }
        for member in &mut roster.members {
            if let Some(role) = self.roles.get(&member.id) {
                member.role = *role;
            }
        }
    }
}

pub(in crate::access) fn valid_managed_identity(
    roster: &ServerRoster,
    id: &str,
    name: &str,
) -> bool {
    hexadecimal(id, 32)
        && valid_name(name)
        && id != roster.coordinator_id
        && !roster.members.iter().any(|member| member.id == id)
}

#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::access) struct ManagedInvite {
    pub role: ServerRole,
    pub expires_at_ms: u64,
}

#[derive(Clone, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::access) struct ManagedCredentials {
    pub invites: BTreeMap<String, ManagedInvite>,
    pub peers: BTreeMap<String, String>,
}

pub(in crate::access) fn new_managed_invite(
    role: ServerRole,
    now: u64,
) -> Result<(Invitation, String, ManagedInvite)> {
    let code = format!("{INVITE_PREFIX}{}", random(16)?);
    let digest = hash(&code);
    let expires_at_ms = now.saturating_add(INVITE_MS);
    Ok((
        Invitation {
            code,
            expires_at_ms,
        },
        digest,
        ManagedInvite {
            role,
            expires_at_ms,
        },
    ))
}

pub(in crate::access) fn managed_join_digests(
    code: &str,
    name: &str,
    token: &str,
) -> Result<(String, String)> {
    validate_join_fields(code, name)?;
    let credential = credential_digest(token, PEER_PREFIX, 64)
        .ok_or(Error(400, "Invalid server credential."))?;
    Ok((hash(code), credential))
}

impl ManagedCredentials {
    pub(in crate::access) fn member(&self, token: &str) -> Option<&str> {
        let digest = credential_digest(token, PEER_PREFIX, 64)?;
        self.peers
            .iter()
            .find(|(_, value)| bool::from(value.as_bytes().ct_eq(digest.as_bytes())))
            .map(|(id, _)| id.as_str())
    }

    pub(in crate::access) fn add_invite(
        &mut self,
        digest: String,
        invite: ManagedInvite,
        now: u64,
    ) -> bool {
        self.invites.retain(|_, entry| entry.expires_at_ms > now);
        if self.invites.len() >= MAX_INVITES
            || invite.expires_at_ms <= now
            || !hexadecimal(&digest, 64)
        {
            return false;
        }
        self.invites.insert(digest, invite);
        true
    }
}

pub(in crate::access) const MANAGED_MEMBER_LIMIT: usize = MAX_MEMBERS;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::access) struct SignedDirectoryRoles {
    pub roles: DirectoryRoles,
    proof: DirectoryAttestation,
}

impl SignedDirectoryRoles {
    fn signing_bytes(
        roles: &DirectoryRoles,
        readiness: &RecoveryReadiness,
        index: u64,
    ) -> Result<Vec<u8>> {
        serde_json::to_vec(&(
            "acheflow-managed-directory-roles-v1",
            readiness,
            index,
            roles,
        ))
        .map_err(|_| unavailable())
    }

    fn verifies(&self, publication: &RecoveryPublication) -> bool {
        let checkpoint = &publication.checkpoint;
        self.roles.valid(&checkpoint.roster)
            && self
                .roles
                .anchor(&checkpoint.roster, &publication.readiness.candidate)
                == checkpoint
                    .roster
                    .anchors
                    .get(&publication.readiness.candidate)
                    .map(String::as_str)
            && self
                .roles
                .network_voters(&checkpoint.roster)
                .is_some_and(|current| {
                    current
                        .server_ids
                        .contains(&publication.readiness.candidate)
                })
            && self
                .roles
                .network_voter_history
                .iter()
                .all(|commit| commit.log_index <= self.roles.index)
            && self.roles.voter_authorizations.len()
                <= self.roles.network_voter_history.len()
                    + usize::from(self.roles.network_voter_change.is_some())
            && self
                .roles
                .voter_authorizations
                .iter()
                .zip(
                    self.roles
                        .network_voter_history
                        .iter()
                        .map(|commit| &commit.voters)
                        .chain(self.roles.network_voter_change.iter()),
                )
                .all(|(proof, voters)| &proof.target == voters)
            && self
                .roles
                .committed_authorizations()
                .starts_with(&publication.readiness.voter_authorizations)
            && authorized_voters(checkpoint, &self.roles.voter_authorizations).is_some()
            && self
                .roles
                .workspace_voters
                .iter()
                .all(|(workspace, voters)| {
                    checkpoint
                        .workspace_voters
                        .get(workspace)
                        .is_some_and(|baseline| {
                            voters.revision > baseline.revision
                                && voters
                                    .server_ids
                                    .iter()
                                    .all(|id| baseline.server_ids.contains(id))
                        })
                })
            && checkpoint.workspace_voters.keys().all(|workspace| {
                self.roles
                    .voters_for(checkpoint, workspace)
                    .is_some_and(|voters| {
                        voters
                            .server_ids
                            .iter()
                            .all(|id| !self.roles.removed.contains(id))
                    })
            })
            && Self::signing_bytes(
                &self.roles,
                &publication.readiness,
                publication.certificate.index,
            )
            .and_then(|bytes| {
                directory_authority::verify_message(
                    &publication.readiness.successor_key,
                    &self.proof,
                    &bytes,
                )
            })
            .is_ok()
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::access) struct RecoveryPublication {
    pub checkpoint: DirectoryCheckpoint,
    pub readiness: RecoveryReadiness,
    pub certificate: RecoveryCertificate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub managed_roles: Option<SignedDirectoryRoles>,
}

impl Registry {
    pub(in crate::access) fn sign_voter_authorization(
        &self,
        checkpoint: &DirectoryCheckpoint,
        previous: &DirectoryVoters,
        target: &DirectoryVoters,
    ) -> Result<DirectoryAttestation> {
        let voter = self.server_id();
        let key = checkpoint
            .roster
            .quorum_keys
            .get(&voter)
            .ok_or_else(forbidden)?;
        let bytes = VoterAuthorization::signing_bytes(checkpoint, previous, target)?;
        self.sign_quorum_message(key, &bytes)
    }

    pub(in crate::access) fn sign_recovery_receipt(
        &self,
        checkpoint: &DirectoryCheckpoint,
        recovery: &RecoveryReadiness,
        index: u64,
    ) -> Result<RecoveryReceipt> {
        let voter = self.server_id();
        let key = checkpoint
            .roster
            .quorum_keys
            .get(&voter)
            .ok_or_else(forbidden)?;
        let bytes = RecoveryReceipt::signing_bytes(&voter, index, recovery)?;
        let proof = self.sign_quorum_message(key, &bytes)?;
        Ok(RecoveryReceipt {
            voter,
            index,
            proof,
        })
    }

    pub(in crate::access) fn recovery_anchor(&self) -> bool {
        self.inner.lock().is_ok_and(|inner| {
            let local = &inner.disk.server_id;
            inner
                .disk
                .server_membership
                .upstream
                .as_ref()
                .filter(|upstream| !upstream.revoked)
                .and_then(|upstream| upstream.roster.as_ref())
                .is_some_and(|roster| {
                    roster.directory_writes_sealed && roster.anchors.contains_key(local)
                })
        })
    }

    pub(in crate::access) fn authorize_recovery_admin(
        &self,
        actor: &Session,
        now: u64,
    ) -> Result<()> {
        self.inner
            .lock()
            .map_err(|_| unavailable())?
            .disk
            .administrator(actor, now)?;
        Ok(())
    }

    pub(in crate::access) fn sign_managed_directory(
        &self,
        publication: &RecoveryPublication,
        roles: DirectoryRoles,
    ) -> Result<SignedDirectoryRoles> {
        let inner = self.inner.lock().map_err(|_| unavailable())?;
        let local = &inner.disk.server_id;
        let checkpoint = &publication.checkpoint;
        let unavailable = || Error(503, "Certified recovery authority is unavailable.");
        let upstream = inner
            .disk
            .server_membership
            .upstream
            .as_ref()
            .filter(|upstream| {
                !upstream.revoked
                    && upstream.directory_authority_key == Some(checkpoint.authority_key())
            })
            .ok_or_else(unavailable)?;
        let key = upstream
            .successor_signing_key
            .as_ref()
            .filter(|_| {
                upstream.directory_replica.as_ref().is_some_and(|replica| {
                    replica.matches(upstream)
                        && replica.valid(local)
                        && replica.roster == checkpoint.roster
                        && replica.workspace_voters == checkpoint.workspace_voters
                })
            })
            .ok_or_else(unavailable)?;
        if &publication.readiness.candidate != local
            || !roles.valid(&checkpoint.roster)
            || directory_authority::public_key(key)? != publication.readiness.successor_key
        {
            return Err(unavailable());
        }
        let bytes = SignedDirectoryRoles::signing_bytes(
            &roles,
            &publication.readiness,
            publication.certificate.index,
        )?;
        let proof = directory_authority::sign_with(key, &bytes)?;
        Ok(SignedDirectoryRoles { roles, proof })
    }

    pub(in crate::access) fn recovery_verifier_taken(
        &self,
        checkpoint: &DirectoryCheckpoint,
        digest: &str,
    ) -> Result<bool> {
        let inner = self.inner.lock().map_err(|_| unavailable())?;
        let upstream = inner
            .disk
            .server_membership
            .upstream
            .as_ref()
            .filter(|upstream| !upstream.revoked)
            .ok_or_else(unavailable)?;
        let replica = upstream
            .directory_replica
            .as_ref()
            .filter(|replica| {
                replica.matches(upstream)
                    && replica.roster == checkpoint.roster
                    && replica.workspace_voters == checkpoint.workspace_voters
            })
            .ok_or_else(unavailable)?;
        Ok(replica
            .credentials
            .values()
            .any(|value| bool::from(value.as_bytes().ct_eq(digest.as_bytes()))))
    }

    pub(in crate::access) fn authenticate_recovery_peer(
        &self,
        token: &str,
        checkpoint: Option<&DirectoryCheckpoint>,
    ) -> Result<String> {
        let invalid = || Error(401, "Server credential is invalid or revoked.");
        let digest = credential_digest(token, PEER_PREFIX, 64).ok_or_else(invalid)?;
        let inner = self.inner.lock().map_err(|_| unavailable())?;
        let local = &inner.disk.server_id;
        let upstream = inner
            .disk
            .server_membership
            .upstream
            .as_ref()
            .filter(|upstream| !upstream.revoked)
            .ok_or_else(invalid)?;
        let replica = upstream
            .directory_replica
            .as_ref()
            .filter(|replica| replica.matches(upstream) && replica.valid(local))
            .ok_or_else(invalid)?;
        let peer = replica
            .credentials
            .iter()
            .find(|(_, value)| bool::from(value.as_bytes().ct_eq(digest.as_bytes())))
            .map(|(id, _)| id.clone())
            .ok_or_else(invalid)?;
        if checkpoint.is_some_and(|checkpoint| {
            upstream.directory_authority_key != Some(checkpoint.authority_key())
                || replica.roster != checkpoint.roster
                || replica.workspace_voters != checkpoint.workspace_voters
        }) {
            return Err(Error(503, "Directory recovery certificate is unavailable."));
        }
        Ok(peer)
    }
}

impl Registry {
    pub(in crate::access) fn accept_recovered_directory(
        &self,
        token: &str,
        anchor: &str,
        endpoint: &str,
        publication: RecoveryPublication,
    ) -> Result<bool> {
        let invalid = || {
            Error(
                409,
                "Directory recovery certificate does not match the saved network.",
            )
        };
        let mut inner = self.inner.lock().map_err(|_| unavailable())?;
        let local = &inner.disk.server_id;
        let checkpoint = &publication.checkpoint;
        let roster = &checkpoint.roster;
        let cursor = upstream::RecoveryCursor {
            term: publication.readiness.term,
            index: publication.certificate.index,
            candidate: publication.readiness.candidate.clone(),
        };
        let upstream = inner
            .disk
            .server_membership
            .upstream
            .as_ref()
            .filter(|upstream| !upstream.revoked && upstream.token == token)
            .ok_or_else(invalid)?;
        let follows = match &upstream.roster {
            Some(current) => {
                current.anchors.get(anchor).map(String::as_str) == Some(endpoint)
                    && roster.coordinator_id == current.coordinator_id
                    && roster.network_id() == current.network_id()
                    && upstream.directory_authority_key == Some(checkpoint.authority_key())
                    && upstream::roster_follows(current, roster)
            }
            None => {
                upstream.endpoint == endpoint
                    && upstream.directory_authority_key.is_none()
                    && publication
                        .managed_roles
                        .as_ref()
                        .is_some_and(|view| view.roles.admitted.contains_key(local))
            }
        };
        let base_member = if roster.members.iter().any(|member| &member.id == local) {
            local
        } else {
            &cursor.candidate
        };

        if cursor.term == 0
            || cursor.index == 0
            || cursor.candidate != anchor
            || roster.anchors.get(anchor).map(String::as_str) != Some(endpoint)
            || !roster.directory_writes_sealed
            || !follows
            || !upstream::valid_roster(roster, base_member)
            || !publication.managed_roles.as_ref().map_or_else(
                || roster.members.iter().any(|member| &member.id == local),
                |view| view.roles.contains(roster, local),
            )
            || !workspace_voters::valid_configs(&checkpoint.workspace_voters)
            || !upstream.workspace_voters.iter().all(|(id, stored)| {
                checkpoint
                    .workspace_voters
                    .get(id)
                    .is_some_and(|new| new == stored || new.revision > stored.revision)
            })
            || !publication
                .certificate
                .verifies(checkpoint, &publication.readiness)
            || publication
                .managed_roles
                .as_ref()
                .is_some_and(|roles| !roles.verifies(&publication))
        {
            return Err(invalid());
        }
        if let (Some(saved), Some(incoming)) = (&upstream.managed_roles, &publication.managed_roles)
            && ((saved.index == incoming.roles.index && *saved != incoming.roles)
                || (saved.index < incoming.roles.index && !incoming.roles.follows_network(saved)))
        {
            return Err(invalid());
        }
        if let Some(saved) = &upstream.recovery_cursor {
            // A historical certificate can still verify after a new leader
            // takes over. Never let it replace a newer recovery observation.
            if cursor.term < saved.term
                || cursor.index < saved.index
                || (cursor.index == saved.index && &cursor != saved)
            {
                return Err(invalid());
            }
            if &cursor != saved
                && upstream.managed_roles.as_ref().is_some_and(|view| {
                    publication
                        .managed_roles
                        .as_ref()
                        .is_none_or(|incoming| incoming.roles.index < view.index)
                })
            {
                return Err(invalid());
            }
            if &cursor == saved
                && publication.managed_roles.as_ref().is_none_or(|incoming| {
                    upstream.managed_roles.as_ref() == Some(&incoming.roles)
                        || upstream
                            .managed_roles
                            .as_ref()
                            .is_some_and(|saved| saved.index > incoming.roles.index)
                })
            {
                return Ok(false);
            }
        }

        let mut next = inner.disk.clone();
        let upstream = next
            .server_membership
            .upstream
            .as_mut()
            .ok_or_else(invalid)?;
        if upstream.directory_replica.as_ref().is_some_and(|replica| {
            !roster.anchors.contains_key(local)
                || (replica.roster.revision == roster.revision && replica.roster != *roster)
        }) {
            upstream.directory_replica = None;
            upstream.successor_signing_key = None;
        }
        // Fencing advances the catalog revision without changing the verifier set.
        // A provisioned anchor can use its existing private replica after the issuer goes offline.
        if let Some(replica) = upstream.directory_replica.as_mut()
            && !replica.roster.directory_writes_sealed
            && replica.roster.revision.checked_add(1) == Some(roster.revision)
            && replica.workspace_voters == checkpoint.workspace_voters
        {
            let mut sealed = replica.roster.clone();
            sealed.revision = roster.revision;
            sealed.directory_writes_sealed = true;
            if &sealed == roster && replica.valid(local) {
                replica.roster = sealed;
            }
        }
        let checkpoint = publication.checkpoint;
        upstream.roster = Some(checkpoint.roster);
        upstream.workspace_voters = checkpoint.workspace_voters;
        upstream.directory_authority_key = Some(checkpoint.authority.public_key);
        upstream.directory_attestation = Some(checkpoint.authority);
        upstream.recovery_cursor = Some(cursor);
        if let Some(roles) = publication.managed_roles
            && upstream
                .managed_roles
                .as_ref()
                .is_none_or(|saved| roles.roles.index > saved.index)
        {
            upstream.managed_roles = Some(roles.roles);
        }
        persist(&self.path, &next)?;
        inner.disk = next;
        Ok(true)
    }
}
