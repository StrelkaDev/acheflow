use super::*;

/// A read-only replica. The verifiers are private to the coordinator and
/// its authorized anchors; they are not usable as peer bearer tokens.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::access) struct DirectoryReplica {
    pub(super) roster: ServerRoster,
    pub(super) credentials: BTreeMap<String, String>,
    pub(super) workspace_voters: BTreeMap<String, WorkspaceVoters>,
}

pub(super) fn credential_verifiers(membership: &Membership) -> BTreeMap<String, String> {
    membership
        .peers
        .iter()
        .map(|peer| (peer.member.id.clone(), peer.token_hash.clone()))
        .collect()
}

pub(super) fn credentials_digest(credentials: &BTreeMap<String, String>) -> String {
    // Strings are already credential hashes. A sorted map gives the same
    // commitment to the coordinator and to every replica.
    let encoded = serde_json::to_string(&("acheflow-directory-verifiers-v1", credentials))
        .expect("string maps always serialize to JSON");
    hash(&encoded)
}

impl DirectoryReplica {
    pub(super) fn from_membership(membership: &Membership, coordinator_id: &str) -> Self {
        Self {
            roster: membership.snapshot(coordinator_id),
            credentials: credential_verifiers(membership),
            workspace_voters: membership.workspace_voters.clone(),
        }
    }

    pub(super) fn digest(&self) -> Result<String> {
        let encoded = serde_json::to_string(self).map_err(|_| unavailable())?;
        Ok(hash(&encoded))
    }

    pub(super) fn matches_signed_handoff_digest(&self, digest: &str) -> Result<bool> {
        if self.digest()? == digest {
            return Ok(true);
        }
        // A delegation can have been durably signed before the roster began
        // carrying the verifier commitment.
        let mut legacy = self.clone();
        if legacy.roster.directory_credentials_digest.take().is_none() {
            return Ok(false);
        }
        Ok(legacy.digest()? == digest)
    }

    pub(super) fn valid(&self, local_id: &str) -> bool {
        upstream::valid_roster(&self.roster, local_id)
            && self.roster.anchors.contains_key(local_id)
            && workspace_voters::valid_configs(&self.workspace_voters)
            && self
                .roster
                .directory_credentials_digest
                .as_ref()
                .is_none_or(|digest| *digest == credentials_digest(&self.credentials))
            && self.credentials.len() == self.roster.members.len()
            && self.roster.members.iter().all(|member| {
                self.credentials
                    .get(&member.id)
                    .is_some_and(|hash| hexadecimal(hash, 64))
            })
    }

    pub(super) fn matches(&self, upstream: &upstream::Upstream) -> bool {
        upstream.roster.as_ref() == Some(&self.roster)
            && upstream.workspace_voters == self.workspace_voters
    }
}

impl Registry {
    pub(in crate::access) fn export_directory_replica(
        &self,
        token: &str,
    ) -> Result<DirectoryReplica> {
        let inner = self.inner.lock().map_err(|_| unavailable())?;
        let membership = &inner.disk.server_membership;
        membership.allow_coordination()?;
        let anchor = membership.authenticated_peer(token)?;
        if !membership.anchors.contains_key(&anchor.id) {
            return Err(Error(
                403,
                "Only configured anchors can replicate the network directory.",
            ));
        }
        Ok(DirectoryReplica::from_membership(
            membership,
            &inner.disk.server_id,
        ))
    }

    pub(in crate::access) fn directory_replica_source(&self) -> Option<(String, String)> {
        let inner = self.inner.lock().ok()?;
        let upstream = inner.disk.server_membership.upstream.as_ref()?;
        if upstream.revoked
            || !upstream
                .roster
                .as_ref()?
                .anchors
                .contains_key(&inner.disk.server_id)
            || upstream
                .directory_replica
                .as_ref()
                .is_some_and(|replica| replica.matches(upstream))
        {
            return None;
        }
        Some((upstream.endpoint.clone(), upstream.token.clone()))
    }

    pub(in crate::access) fn accept_directory_replica(
        &self,
        token: &str,
        mut replica: DirectoryReplica,
    ) -> Result<()> {
        replica.roster.normalize_network_id();
        let mut inner = self.inner.lock().map_err(|_| unavailable())?;
        let invalid = || {
            Error(
                409,
                "Directory replica does not match the confirmed coordinator state.",
            )
        };
        let local = &inner.disk.server_id;
        let mut next = inner.disk.clone();
        let upstream = next
            .server_membership
            .upstream
            .as_mut()
            .filter(|upstream| !upstream.revoked && upstream.token == token)
            .ok_or_else(invalid)?;

        if !replica.valid(local) || !replica.matches(upstream) {
            return Err(invalid());
        }
        if let Some(saved) = &upstream.directory_replica {
            if saved == &replica {
                return Ok(());
            }
            if saved.roster.revision == replica.roster.revision
                && saved.credentials != replica.credentials
            {
                return Err(invalid());
            }
        }
        upstream.directory_replica = Some(replica);
        persist(&self.path, &next)?;
        inner.disk = next;
        Ok(())
    }
}
