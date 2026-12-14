use super::*;
use crate::quorum::relay::{QuorumGroup, QuorumNode};
use acheflow_media_api::server_membership::SetDirectoryVoters;

pub(super) fn valid_config(config: Option<&DirectoryVoters>) -> bool {
    config.is_none_or(|voters| {
        voters.revision > 0 && workspace_voters::valid_voter_ids(&voters.server_ids)
    })
}

pub(super) fn valid_learners(active: bool, learners: &BTreeMap<String, QuorumNode>) -> bool {
    learners.is_empty()
        || (active
            && learners.len() <= MAX_MEMBERS
            && learners.iter().all(|(id, node)| {
                hexadecimal(id, 32) && node.signing_key != [0; 32] && node.agreement_key != [0; 32]
            }))
}

pub(super) fn project_first_change(roster: &mut ServerRoster) {
    if let Some(first) = roster.directory_voter_history.first() {
        roster.directory_voter_change = Some(first.voters.clone());
    }
    roster.directory_voter_history.clear();
}

pub(super) fn valid_change(roster: &ServerRoster) -> bool {
    if roster.directory_voter_history.is_empty() && roster.directory_voter_change.is_none() {
        return true;
    }
    let Some(initial) = roster
        .directory_voters
        .as_ref()
        .filter(|_| roster.directory_quorum_active)
    else {
        return false;
    };
    let valid_target = |current: &DirectoryVoters, target: &DirectoryVoters| {
        valid_config(Some(target))
            && current.revision.checked_add(1) == Some(target.revision)
            && current.server_ids != target.server_ids
            && target.server_ids.iter().all(|id| {
                initial.server_ids.contains(id) || roster.directory_learners.contains_key(id)
            })
    };
    let mut current = initial;
    let mut index = 0;
    for commit in &roster.directory_voter_history {
        if commit.log_index <= index || !valid_target(current, &commit.voters) {
            return false;
        }
        index = commit.log_index;
        current = &commit.voters;
    }
    roster
        .directory_voter_change
        .as_ref()
        .is_none_or(|target| valid_target(current, target))
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::access) struct CommitReceipt {
    pub network_id: String,
    pub revision: u64,
    pub log_index: u64,
}

impl CommitReceipt {
    pub fn signing_bytes(&self) -> Result<Vec<u8>> {
        let mut bytes = b"acheflow/directory-voter-commit/v1\0".to_vec();
        serde_json::to_writer(&mut bytes, self).map_err(|_| unavailable())?;
        Ok(bytes)
    }
}

pub(super) fn follows(current: &ServerRoster, incoming: &ServerRoster) -> bool {
    if current.directory_quorum_active {
        return incoming.directory_quorum_active
            && (!current.directory_writes_sealed || incoming.directory_writes_sealed)
            && incoming.directory_voters == current.directory_voters
            && incoming
                .directory_voter_history
                .starts_with(&current.directory_voter_history)
            && current
                .directory_voter_change
                .as_ref()
                .is_none_or(|target| {
                    incoming
                        .directory_voter_history
                        .get(current.directory_voter_history.len())
                        .map(|commit| &commit.voters)
                        .or(incoming.directory_voter_change.as_ref())
                        == Some(target)
                })
            && current
                .directory_learners
                .iter()
                .all(|(id, node)| incoming.directory_learners.get(id) == Some(node));
    }
    current.directory_voters.as_ref().is_none_or(|current| {
        incoming
            .directory_voters
            .as_ref()
            .is_some_and(|incoming| incoming.revision > current.revision || incoming == current)
    })
}

impl Registry {
    pub(in crate::access) fn propose_directory_voter_change(
        &self,
        actor: &Session,
        mut request: SetDirectoryVoters,
        now: u64,
    ) -> Result<DirectoryVoters> {
        let mut inner = self.inner.lock().map_err(|_| unavailable())?;
        inner.disk.administrator(actor, now)?;
        let membership = &inner.disk.server_membership;
        membership.allow_legacy_directory_writes()?;
        let roster = membership.snapshot(&inner.disk.server_id);
        let current = roster
            .directory_voter_history
            .last()
            .map(|commit| &commit.voters)
            .or(roster.directory_voters.as_ref())
            .filter(|_| roster.directory_quorum_active)
            .ok_or(Error(
                409,
                "Activate the directory quorum before changing its voters.",
            ))?;
        request.server_ids.sort_unstable();
        if let Some(target) = &roster.directory_voter_change {
            return if request.expected_revision == current.revision
                && target.server_ids == request.server_ids
            {
                Ok(target.clone())
            } else {
                Err(Error(
                    409,
                    "This directory already has an authorized voter change.",
                ))
            };
        }
        if current.revision.checked_sub(1) == Some(request.expected_revision)
            && roster.directory_voter_history.last().is_some()
            && current.server_ids == request.server_ids
        {
            return Ok(current.clone());
        }
        if request.expected_revision != current.revision {
            return Err(Error(
                409,
                "Directory voting configuration changed. Review it before retrying.",
            ));
        }
        let target = DirectoryVoters {
            revision: current.revision.checked_add(1).ok_or_else(unavailable)?,
            server_ids: request.server_ids,
        };
        if !valid_config(Some(&target)) || target.server_ids == current.server_ids {
            return Err(Error(400, "Invalid target directory voting set."));
        }
        if !target.server_ids.iter().all(|id| {
            let node = QuorumNode::from_roster(&roster, id);
            node.is_some()
                && (roster
                    .directory_voters
                    .as_ref()
                    .is_some_and(|initial| initial.server_ids.contains(id))
                    || roster.directory_learners.get(id) == node.as_ref())
        }) {
            return Err(Error(409, "Admit new directory voters as learners first."));
        }
        let mut next = inner.disk.clone();
        next.server_membership.directory_voter_change = Some(target.clone());
        next.server_membership.advance(&next.server_id)?;
        persist(&self.path, &next)?;
        inner.disk = next;
        Ok(target)
    }

    pub(in crate::access) fn record_directory_commit(
        &self,
        token: Option<&str>,
        receipt: CommitReceipt,
        proof: DirectoryAttestation,
    ) -> Result<()> {
        let mut inner = self.inner.lock().map_err(|_| unavailable())?;
        let membership = &inner.disk.server_membership;
        membership.allow_legacy_directory_writes()?;
        let sender = match token {
            Some(token) => membership.authenticated_peer(token)?.id.clone(),
            None => inner.disk.server_id.clone(),
        };
        let invalid = || Error(403, "Invalid directory voter receipt.");
        let key = membership.quorum_keys.get(&sender).ok_or_else(invalid)?;
        directory_authority::verify_message(key, &proof, &receipt.signing_bytes()?)
            .map_err(|_| invalid())?;
        let target = membership
            .directory_voter_change
            .as_ref()
            .filter(|target| target.revision == receipt.revision)
            .ok_or(Error(409, "Directory voter change is no longer pending."))?;
        let previous = membership
            .directory_voter_history
            .last()
            .map_or(0, |commit| commit.log_index);
        let network = membership
            .network_id
            .as_deref()
            .unwrap_or(&inner.disk.server_id);
        if receipt.network_id != network
            || receipt.log_index <= previous
            || !target.server_ids.contains(&sender)
        {
            return Err(invalid());
        }
        let target = target.clone();
        inner
            .directory_commit_receipts
            .insert(sender, receipt.clone());
        let reached = target
            .server_ids
            .iter()
            .filter(|id| inner.directory_commit_receipts.get(*id) == Some(&receipt))
            .count()
            > target.server_ids.len() / 2;
        if reached {
            let mut next = inner.disk.clone();
            next.server_membership.directory_voter_change = None;
            next.server_membership
                .directory_voter_history
                .push(DirectoryVoterCommit {
                    voters: target,
                    log_index: receipt.log_index,
                });
            next.server_membership.advance(&next.server_id)?;
            persist(&self.path, &next)?;
            inner.disk = next;
            inner.directory_commit_receipts.clear();
        }
        Ok(())
    }

    pub(in crate::access) fn prepare_directory_quorum(&self) -> Result<Option<QuorumGroup>> {
        let mut inner = self.inner.lock().map_err(|_| unavailable())?;
        let membership = &inner.disk.server_membership;
        let Some(roster) = membership.anchor_roster(&inner.disk.server_id) else {
            return Ok(None);
        };
        let Some(voters) = roster.directory_voters.as_ref() else {
            return Ok(None);
        };
        if !roster.directory_quorum_active {
            if membership.upstream.is_some()
                || !voters
                    .server_ids
                    .iter()
                    .all(|id| QuorumNode::from_roster(&roster, id).is_some())
                || (voters.server_ids.len() > 1
                    && !roster
                        .anchors
                        .keys()
                        .any(|id| roster.quorum_keys.contains_key(id)))
            {
                return Ok(None);
            }
            // Publish one immutable initial membership before any voter opens a log.
            let mut next = inner.disk.clone();
            next.server_membership.directory_quorum_active = true;
            next.server_membership.advance(&next.server_id)?;
            persist(&self.path, &next)?;
            inner.disk = next;
        }
        let local = &inner.disk.server_id;
        if !voters.server_ids.contains(local)
            && !roster
                .directory_learners
                .get(local)
                .is_some_and(|node| QuorumNode::from_roster(&roster, local).as_ref() == Some(node))
        {
            return Ok(None);
        }
        Ok(Some(QuorumGroup {
            network_id: roster.network_id().to_owned(),
            workspace_id: None,
            voters_revision: voters.revision,
        }))
    }

    pub(in crate::access) fn admit_directory_learner(
        &self,
        actor: &Session,
        id: &str,
        now: u64,
    ) -> Result<()> {
        let mut inner = self.inner.lock().map_err(|_| unavailable())?;
        inner.disk.administrator(actor, now)?;
        let membership = &inner.disk.server_membership;
        membership.allow_legacy_directory_writes()?;
        let voters = membership
            .directory_voters
            .as_ref()
            .filter(|_| membership.directory_quorum_active)
            .ok_or(Error(
                409,
                "Activate the directory quorum before admitting learners.",
            ))?;
        if voters.server_ids.iter().any(|voter| voter == id) {
            return Err(Error(409, "This server is already a directory voter."));
        }
        let roster = membership.snapshot(&inner.disk.server_id);
        let node = QuorumNode::from_roster(&roster, id).ok_or(Error(
            409,
            "Register both quorum keys before admitting the server.",
        ))?;
        if let Some(saved) = roster.directory_learners.get(id) {
            return if saved == &node {
                Ok(())
            } else {
                Err(Error(409, "The learner's quorum keys have changed."))
            };
        }
        if roster.directory_learners.len() >= MAX_MEMBERS {
            return Err(Error(409, "Directory learner limit reached."));
        }
        let mut next = inner.disk.clone();
        next.server_membership
            .directory_learners
            .insert(id.into(), node);
        next.server_membership.advance(&next.server_id)?;
        persist(&self.path, &next)?;
        inner.disk = next;
        Ok(())
    }

    pub(in crate::access) fn set_directory_voters(
        &self,
        actor: &Session,
        mut request: SetDirectoryVoters,
        now: u64,
    ) -> Result<DirectoryVoters> {
        let mut inner = self.inner.lock().map_err(|_| unavailable())?;
        inner.disk.administrator(actor, now)?;
        let membership = &inner.disk.server_membership;
        membership.allow_legacy_directory_writes()?;
        request.server_ids.sort_unstable();
        if !workspace_voters::valid_voter_ids(&request.server_ids) {
            return Err(Error(400, "Invalid directory voting servers."));
        }
        let current = membership.directory_voters.as_ref();
        if let Some(current) = current
            && current.server_ids == request.server_ids
        {
            return Ok(current.clone());
        }
        if membership.directory_quorum_active {
            return Err(Error(
                409,
                "Change active directory voters through Raft membership reconfiguration.",
            ));
        }
        let revision = current.map_or(0, |voters| voters.revision);
        if request.expected_revision != revision {
            return Err(Error(
                409,
                "Directory voting configuration changed. Review it before retrying.",
            ));
        }
        let local = &inner.disk.server_id;
        if !request.server_ids.iter().all(|id| {
            id == local
                || current.is_some_and(|voters| voters.server_ids.contains(id))
                || (membership.peers.iter().any(|peer| &peer.member.id == id)
                    && membership.quorum_keys.contains_key(id)
                    && membership.quorum_agreement_keys.contains_key(id))
        }) {
            return Err(Error(
                409,
                "New directory voters must be registered with both quorum keys.",
            ));
        }
        let voters = DirectoryVoters {
            revision: revision.checked_add(1).ok_or_else(unavailable)?,
            server_ids: request.server_ids,
        };
        let mut next = inner.disk.clone();
        if voters.server_ids.contains(local) {
            let signing = directory_authority::public_key(
                next.quorum_signing_key.as_ref().ok_or_else(unavailable)?,
            )?;
            let agreement = quorum_identity::agreement_public(&next)?;
            if membership
                .quorum_keys
                .get(local)
                .is_some_and(|key| key != &signing)
                || membership
                    .quorum_agreement_keys
                    .get(local)
                    .is_some_and(|key| key != &agreement)
            {
                return Err(Error(
                    409,
                    "Local quorum keys differ from the registered identity.",
                ));
            }
            next.server_membership
                .quorum_keys
                .insert(local.clone(), signing);
            next.server_membership
                .quorum_agreement_keys
                .insert(local.clone(), agreement);
        }
        next.server_membership.directory_voters = Some(voters.clone());
        next.server_membership.advance(local)?;
        next.server_membership.validate(local)?;
        persist(&self.path, &next)?;
        inner.disk = next;
        Ok(voters)
    }
}
