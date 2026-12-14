use super::*;

use crate::quorum::relay::QuorumGroup;

/// Signed public registry state. Credential verifiers stay on the coordinator
/// and its provisioned directory replicas.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::access) struct DirectoryCheckpoint {
    pub roster: ServerRoster,
    pub workspace_voters: BTreeMap<String, WorkspaceVoters>,
    pub(super) authority: DirectoryAttestation,
}

impl DirectoryCheckpoint {
    pub(super) fn authority_key(&self) -> [u8; 32] {
        self.authority.public_key
    }

    pub(super) fn digest(&self) -> Result<String> {
        serde_json::to_string(self)
            .map(|value| hash(&value))
            .map_err(|_| unavailable())
    }

    pub fn authentic(&self) -> bool {
        directory_authority::verify_directory(
            Some(self.authority.public_key),
            Some(self.authority.clone()),
            &self.roster,
            &self.workspace_voters,
        )
        .is_ok()
    }
}

impl Registry {
    pub(in crate::access) fn directory_checkpoint(
        &self,
        group: &QuorumGroup,
    ) -> Result<Option<DirectoryCheckpoint>> {
        let inner = self.inner.lock().map_err(|_| unavailable())?;
        let membership = &inner.disk.server_membership;
        let local = &inner.disk.server_id;
        let Some(roster) = membership.anchor_roster(local).filter(|roster| {
            group.workspace_id.is_none()
                && roster.directory_quorum_active
                && roster.network_id() == group.network_id
                && roster.directory_credentials_digest.is_some()
                && roster
                    .directory_voters
                    .as_ref()
                    .is_some_and(|voters| voters.revision == group.voters_revision)
        }) else {
            return Ok(None);
        };
        let (authority, workspace_voters) = match &membership.upstream {
            Some(upstream) => {
                let Some(proof) = upstream
                    .directory_attestation
                    .as_ref()
                    .filter(|proof| Some(proof.public_key) == upstream.directory_authority_key)
                else {
                    return Ok(None);
                };
                (proof.clone(), upstream.workspace_voters.clone())
            }
            None => (
                membership.attest_directory(&roster)?,
                membership.workspace_voters.clone(),
            ),
        };
        Ok(Some(DirectoryCheckpoint {
            roster,
            workspace_voters,
            authority,
        }))
    }
}
