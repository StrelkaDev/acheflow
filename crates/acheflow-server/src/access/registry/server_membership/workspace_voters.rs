use super::*;
use acheflow_media_api::server_membership::SetWorkspaceVoters;
use tokio::time::Instant;

const MAX_CONFIGURED_WORKSPACES: usize = 128;
const MAX_CONFIGURED_VOTER_ENTRIES: usize = 1024;

fn valid_workspace(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

fn valid_voters(voters: &WorkspaceVoters) -> bool {
    voters.revision > 0 && valid_voter_ids(&voters.server_ids)
}

pub(in crate::access) fn valid_voter_ids(ids: &[String]) -> bool {
    !ids.is_empty()
        && ids.len() <= MAX_MEMBERS + 1
        && ids.iter().all(|id| hexadecimal(id, 32))
        && ids.windows(2).all(|pair| pair[0] < pair[1])
}

pub(super) fn valid_configs(configs: &BTreeMap<String, WorkspaceVoters>) -> bool {
    configs.len() <= MAX_CONFIGURED_WORKSPACES
        && configs
            .iter()
            .all(|(id, voters)| valid_workspace(id) && valid_voters(voters))
        && configs
            .values()
            .map(|voters| voters.server_ids.len())
            .sum::<usize>()
            <= MAX_CONFIGURED_VOTER_ENTRIES
}

impl Registry {
    pub(in crate::access) fn set_workspace_voters(
        &self,
        actor: &Session,
        workspace: &str,
        local_workspace: Option<&str>,
        mut request: SetWorkspaceVoters,
        now: u64,
    ) -> Result<WorkspaceVoters> {
        let mut inner = self.inner.lock().map_err(|_| unavailable())?;
        inner.disk.administrator(actor, now)?;
        let membership = &inner.disk.server_membership;
        membership.allow_legacy_directory_writes()?;
        request.server_ids.sort_unstable();
        let current = membership.workspace_voters.get(workspace);
        let revision = current.map_or(0, |voters| voters.revision);
        let voters = WorkspaceVoters {
            revision: revision.checked_add(1).ok_or_else(unavailable)?,
            server_ids: request.server_ids,
        };
        if !valid_workspace(workspace) || !valid_voters(&voters) {
            return Err(Error(400, "Invalid workspace or voting servers."));
        }
        if let Some(current) = current
            && current.server_ids == voters.server_ids
        {
            return Ok(current.clone());
        }
        if request.expected_revision != revision {
            return Err(Error(
                409,
                "Workspace voting configuration changed. Review it before retrying.",
            ));
        }
        let observed_at = Instant::now();
        if !voters.server_ids.iter().all(|id| {
            if current.is_some_and(|current| current.server_ids.contains(id)) {
                return true;
            }
            if id == &inner.disk.server_id {
                local_workspace == Some(workspace)
            } else {
                membership.peers.iter().any(|peer| &peer.member.id == id)
                    && inner.discovery.peer_confirmed(id, workspace, observed_at)
            }
        }) {
            return Err(Error(
                409,
                "Voting servers must be active in the selected workspace.",
            ));
        }
        let mut next = inner.disk.clone();
        next.server_membership
            .workspace_voters
            .insert(workspace.into(), voters.clone());
        if !valid_configs(&next.server_membership.workspace_voters) {
            return Err(Error(409, "Workspace voting configuration limit reached."));
        }
        persist(&self.path, &next)?;
        inner.disk = next;
        Ok(voters)
    }
}
