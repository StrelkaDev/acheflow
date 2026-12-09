use super::*;
use acheflow_media_api::{
    server_membership::{
        DirectoryReplicaStatus, PeerSnapshot, ServerConnection, ServerConnectionState,
    },
    server_workspace::{SavedExecutorRules, SavedProject},
};
use tokio::time::Instant;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::access) struct Upstream {
    pub endpoint: String,
    pub token: String,
    pub roster: Option<ServerRoster>,
    pub revoked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_project: Option<SavedProject>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executor_rules: Option<SavedExecutorRules>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub workspace_voters: BTreeMap<String, WorkspaceVoters>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) directory_replica: Option<directory_replica::DirectoryReplica>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) directory_authority_key: Option<[u8; 32]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) successor_signing_key: Option<[u8; 32]>,
}

impl Upstream {
    pub(super) fn validate(&self, local_id: &str) -> Result<()> {
        if self.successor_signing_key.is_some() && self.directory_replica.is_none()
            || !workspace_voters::valid_configs(&self.workspace_voters)
            || (self.roster.is_none()
                && (!self.workspace_voters.is_empty() || self.directory_authority_key.is_some()))
            || self.directory_replica.as_ref().is_some_and(|replica| {
                !replica.valid(local_id)
                    || self.roster.as_ref().is_none_or(|roster| {
                        !roster.anchors.contains_key(local_id)
                            || roster.coordinator_id != replica.roster.coordinator_id
                            || roster.network_id() != replica.roster.network_id()
                            || roster.revision < replica.roster.revision
                            || (roster.revision == replica.roster.revision
                                && roster != &replica.roster)
                    })
            })
            || credential_digest(&self.token, PEER_PREFIX, 64).is_none()
            || crate::access::server_membership::coordinator_url(&self.endpoint)
                .ok()
                .as_deref()
                != Some(self.endpoint.as_str())
            || self.revoked && self.roster.is_some()
            || self.saved_project.is_some() && self.roster.is_none()
            || !self.saved_project.as_ref().is_none_or(valid_project)
            || self.executor_rules.as_ref().is_some_and(|rules| {
                rules.rules.validate().is_err()
                    || !self
                        .saved_project
                        .as_ref()
                        .is_some_and(|project| rules_match(rules, project))
            })
            || self
                .roster
                .as_ref()
                .is_some_and(|roster| !valid_roster(roster, local_id))
        {
            return Err(unavailable());
        }
        Ok(())
    }
}

fn rules_match(rules: &SavedExecutorRules, project: &SavedProject) -> bool {
    rules.revision == project.revision
        && project
            .summary
            .as_ref()
            .is_some_and(|summary| summary.id == rules.workspace_id)
}

pub(super) fn valid_project(project: &SavedProject) -> bool {
    project.summary.as_ref().is_none_or(|summary| {
        !summary.id.is_empty()
            && summary.id.len() <= 128
            && summary
                .id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-')
            && summary.name.chars().count() <= 160
    })
}

pub(super) fn valid_roster(roster: &ServerRoster, local_id: &str) -> bool {
    let mut ids = BTreeSet::new();
    roster.coordinator_id != local_id
        && hexadecimal(&roster.coordinator_id, 32)
        && hexadecimal(roster.network_id(), 32)
        && roster.revision > 0
        && roster.members.len() <= MAX_MEMBERS
        && roster.members.iter().all(|member| {
            member.id != roster.coordinator_id
                && hexadecimal(&member.id, 32)
                && valid_name(&member.name)
                && ids.insert(member.id.as_str())
        })
        && ids.contains(local_id)
        && valid_anchors(&roster.anchors, &roster.coordinator_id, |id| {
            ids.contains(id)
        })
        && quorum_identity::valid_keys(&roster.quorum_keys, &roster.coordinator_id, |id| {
            ids.contains(id)
        })
        && quorum_identity::valid_agreement_keys(&roster.quorum_agreement_keys, &roster.quorum_keys)
}

impl Registry {
    pub(in crate::access) fn upstream(&self) -> Option<Upstream> {
        self.inner
            .lock()
            .ok()?
            .disk
            .server_membership
            .upstream
            .clone()
    }

    pub(in crate::access) fn server_connection(
        &self,
        actor: &Session,
        now: u64,
        fresh: bool,
    ) -> Result<ServerConnection> {
        use ServerConnectionState::*;
        let inner = self.inner.lock().map_err(|_| unavailable())?;
        let disk = &inner.disk;
        let actor = disk.administrator(actor, now)?;
        let membership = &disk.server_membership;
        let can_connect = actor.user.id == disk.owner_user && membership.peers.is_empty();
        let Some(upstream) = &membership.upstream else {
            let roster = membership.snapshot(&disk.server_id);
            let message_support =
                inner
                    .discovery
                    .view(&disk.server_id, Some(&roster), Instant::now());
            return Ok(ServerConnection {
                state: Standalone,
                coordinator_url: None,
                roster: Some(roster),
                can_connect,
                local_project: None,
                coordinator_project: None,
                message_support,
                workspace_voters: membership.workspace_voters.clone(),
                directory_replica: None,
                directory_handoff: membership
                    .directory_handoff
                    .as_ref()
                    .map(|handoff| handoff.claims.status()),
            });
        };
        let state = match (upstream.revoked, upstream.roster.is_some(), fresh) {
            (true, _, _) => Revoked,
            (false, false, _) => Pending,
            (false, true, true) => Connected,
            (false, true, false) => Unreachable,
        };
        Ok(ServerConnection {
            state,
            directory_handoff: None,
            coordinator_url: Some(upstream.endpoint.clone()),
            roster: upstream.roster.clone(),
            can_connect: can_connect && matches!(state, Pending | Revoked),
            local_project: None,
            coordinator_project: upstream.saved_project.clone(),
            workspace_voters: upstream.workspace_voters.clone(),
            directory_replica: upstream.directory_replica.as_ref().map(|replica| {
                DirectoryReplicaStatus {
                    roster_revision: replica.roster.revision,
                    caught_up: fresh && replica.matches(upstream),
                }
            }),
            message_support: inner.discovery.view(
                &disk.server_id,
                if state == Connected {
                    upstream.roster.as_ref()
                } else {
                    None
                },
                Instant::now(),
            ),
        })
    }

    pub(in crate::access) fn prepare_upstream(
        &self,
        actor: &Session,
        endpoint: String,
        now: u64,
    ) -> Result<Upstream> {
        let mut inner = self.inner.lock().map_err(|_| unavailable())?;
        let disk = &inner.disk;
        let actor = disk.administrator(actor, now)?;
        if disk.server_membership.directory_handoff.is_some() {
            return Err(Error(
                409,
                "Network directory authority has been transferred.",
            ));
        }
        if actor.user.id != disk.owner_user {
            return Err(forbidden());
        }
        if !disk.server_membership.peers.is_empty() {
            return Err(Error(
                409,
                "Remove this server's members before joining a coordinator.",
            ));
        }
        if let Some(upstream) = &disk.server_membership.upstream {
            if upstream.roster.is_some() {
                return Err(Error(409, "This server has already joined a coordinator."));
            }
            if !upstream.revoked && upstream.endpoint == endpoint {
                return Ok(upstream.clone());
            }
            if !upstream.revoked {
                return Err(Error(
                    409,
                    "Clear the pending connection before changing the coordinator.",
                ));
            }
        }
        let upstream = Upstream {
            endpoint,
            token: format!("{PEER_PREFIX}{}", random(32)?),
            roster: None,
            revoked: false,
            saved_project: None,
            executor_rules: None,
            workspace_voters: BTreeMap::new(),
            directory_replica: None,
            directory_authority_key: None,
            successor_signing_key: None,
        };
        let mut next = disk.clone();
        next.server_membership.upstream = Some(upstream.clone());
        next.server_membership.invites.clear();
        persist(&self.path, &next)?;
        inner.disk = next;
        Ok(upstream)
    }

    pub(in crate::access) fn clear_inactive_upstream(
        &self,
        actor: &Session,
        now: u64,
    ) -> Result<()> {
        let mut inner = self.inner.lock().map_err(|_| unavailable())?;
        let disk = &inner.disk;
        if disk.administrator(actor, now)?.user.id != disk.owner_user {
            return Err(forbidden());
        }
        match &disk.server_membership.upstream {
            None => return Ok(()),
            Some(upstream) if upstream.roster.is_some() => {
                return Err(Error(
                    409,
                    "Remove this server on the coordinator before clearing the connection.",
                ));
            }
            Some(_) => {}
        }
        let mut next = disk.clone();
        next.server_membership.upstream = None;
        persist(&self.path, &next)?;
        inner.disk = next;
        Ok(())
    }

    pub(in crate::access) fn accept_upstream_roster(&self, roster: ServerRoster) -> Result<()> {
        self.accept_upstream_snapshot(
            PeerSnapshot {
                roster,
                saved_project: None,
                executor_rules: None,
                message_support: Vec::new(),
                workspace_voters: BTreeMap::new(),
                directory_authority: None,
            },
            Instant::now(),
        )
        .map(|_| ())
    }

    pub(in crate::access) fn accept_upstream_snapshot(
        &self,
        snapshot: PeerSnapshot,
        request_started: Instant,
    ) -> Result<Option<SavedExecutorRules>> {
        let mut inner = self.inner.lock().map_err(|_| unavailable())?;
        let invalid = || Error(502, "Coordinator returned an invalid server list.");
        let PeerSnapshot {
            mut roster,
            saved_project,
            executor_rules,
            message_support,
            mut workspace_voters,
            directory_authority,
        } = snapshot;
        roster.normalize_network_id();
        if !valid_roster(&roster, &inner.disk.server_id)
            || !workspace_voters::valid_configs(&workspace_voters)
        {
            return Err(invalid());
        }
        let mut next = inner.disk.clone();
        let upstream = next
            .server_membership
            .upstream
            .as_mut()
            .ok_or_else(invalid)?;
        if upstream.revoked {
            return Err(invalid());
        }
        if let Some(current) = &upstream.roster {
            if current.coordinator_id != roster.coordinator_id
                || current.network_id() != roster.network_id()
                || current != &roster && current.revision >= roster.revision
            {
                return Err(invalid());
            }
        }
        let directory_authority_key = directory_authority::verify_directory(
            upstream.directory_authority_key,
            directory_authority,
            &roster,
            &workspace_voters,
        )?;
        let incoming_project = saved_project.filter(valid_project);
        let incoming_rules = if let Some(rules) = executor_rules {
            let project = incoming_project
                .as_ref()
                .and_then(|project| {
                    project
                        .summary
                        .as_ref()
                        .map(|summary| (summary, project.revision))
                })
                .ok_or_else(invalid)?;
            rules.validate().map_err(|_| invalid())?;
            Some(SavedExecutorRules {
                workspace_id: project.0.id.clone(),
                revision: project.1,
                rules,
            })
        } else {
            None
        };
        let saved_project = incoming_project
            .clone()
            .filter(|incoming| {
                upstream
                    .saved_project
                    .as_ref()
                    .is_none_or(|current| incoming.revision > current.revision)
            })
            .or_else(|| upstream.saved_project.clone());
        let accepted_rules = incoming_rules.filter(|_| incoming_project == saved_project);
        let previous_rules = upstream.executor_rules.clone().filter(|rules| {
            saved_project
                .as_ref()
                .is_some_and(|project| rules_match(rules, project))
        });
        if let (Some(previous), Some(incoming)) = (&previous_rules, &accepted_rules)
            && previous != incoming
        {
            return Err(invalid());
        }
        let executor_rules = accepted_rules.clone().or(previous_rules);
        for (workspace, current) in &upstream.workspace_voters {
            use std::collections::btree_map::Entry;
            match workspace_voters.entry(workspace.clone()) {
                Entry::Vacant(entry) => {
                    entry.insert(current.clone());
                }
                Entry::Occupied(mut entry) if entry.get().revision < current.revision => {
                    entry.insert(current.clone());
                }
                Entry::Occupied(entry)
                    if entry.get().revision == current.revision && entry.get() != current =>
                {
                    return Err(invalid());
                }
                _ => {}
            }
        }
        if !workspace_voters::valid_configs(&workspace_voters) {
            return Err(invalid());
        }
        let clear_replica = !roster.anchors.contains_key(&inner.disk.server_id)
            && upstream.directory_replica.is_some();
        if upstream.roster.as_ref() != Some(&roster)
            || upstream.saved_project != saved_project
            || upstream.executor_rules != executor_rules
            || upstream.workspace_voters != workspace_voters
            || upstream.directory_authority_key != directory_authority_key
            || clear_replica
        {
            upstream.roster = Some(roster.clone());
            upstream.saved_project = saved_project;
            upstream.executor_rules = executor_rules;
            upstream.workspace_voters = workspace_voters;
            upstream.directory_authority_key = directory_authority_key;
            if clear_replica {
                upstream.directory_replica = None;
                upstream.successor_signing_key = None;
            }
            persist(&self.path, &next)?;
            inner.disk = next;
        }
        inner
            .discovery
            .update_upstream(&roster, message_support, request_started);
        Ok(accepted_rules)
    }

    pub(in crate::access) fn mark_upstream_revoked(&self) -> Result<()> {
        let mut inner = self.inner.lock().map_err(|_| unavailable())?;
        let mut next = inner.disk.clone();
        let Some(upstream) = next.server_membership.upstream.as_mut() else {
            return Ok(());
        };
        if upstream.roster.take().is_none() {
            return Ok(());
        }
        upstream.revoked = true;
        upstream.saved_project = None;
        upstream.executor_rules = None;
        upstream.workspace_voters.clear();
        upstream.directory_replica = None;
        upstream.directory_authority_key = None;
        upstream.successor_signing_key = None;
        persist(&self.path, &next)?;
        inner.disk = next;
        Ok(())
    }
}
