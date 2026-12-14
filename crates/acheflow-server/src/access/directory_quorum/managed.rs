use super::*;
use crate::access::{
    now,
    registry::{
        Error,
        server_membership::directory_recovery::{
            MANAGED_MEMBER_LIMIT, ManagedCredentials, ManagedInvite, RecoveryPublication,
            managed_join_digests, new_managed_invite, valid_managed_identity,
        },
    },
};
use crate::quorum::relay::QuorumNode;
use acheflow_media_api::{
    access::{Invitation, Session},
    server_membership::{
        DirectoryVoters, ServerJoinRequest, ServerMember, ServerRole, SetDirectoryVoters,
        SetWorkspaceVoters, WorkspaceVoters,
    },
};

pub(super) const ROLE_PREFIX: &str = "acheflow-directory-role-v1:";

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RoleCommand {
    pub certificate_index: u64,
    pub member: String,
    pub role: ServerRole,
}

pub(super) const MEMBERSHIP_PREFIX: &str = "acheflow-directory-membership-v1:";

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct MembershipCommand {
    pub certificate_index: u64,
    action: MembershipAction,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum MembershipAction {
    Role {
        member: String,
        role: ServerRole,
    },
    Invite {
        digest: String,
        invitation: ManagedInvite,
        now: u64,
    },
    Join {
        member: String,
        name: String,
        invite: String,
        verifier: String,
        now: u64,
    },
    Remove {
        member: String,
    },
    Anchor {
        member: String,
        endpoint: Option<String>,
    },
    WorkspaceVoters {
        workspace: String,
        expected_revision: u64,
        voters: Vec<String>,
    },
    NetworkVoters {
        expected_revision: u64,
        voters: Vec<String>,
    },
}

impl MembershipCommand {
    pub(super) fn apply(
        &self,
        checkpoint: &DirectoryCheckpoint,
        authority: &str,
        view: &mut DirectoryRoles,
        private: &mut ManagedCredentials,
        index: u64,
    ) -> Result<(), Error> {
        let roster = &checkpoint.roster;
        match &self.action {
            MembershipAction::Role { member, role } => {
                if !view.contains(roster, member) {
                    return Err(Error(404, "Server member was not found."));
                }
                view.roles.insert(member.clone(), *role);
            }
            MembershipAction::Invite {
                digest,
                invitation,
                now,
            } => {
                return if private.add_invite(digest.clone(), invitation.clone(), *now) {
                    Ok(())
                } else {
                    Err(Error(409, "Server invitation limit reached."))
                };
            }
            MembershipAction::Join {
                member,
                name,
                invite,
                verifier,
                now,
            } => {
                if private.peers.get(member) == Some(verifier) && view.admitted.contains_key(member)
                {
                    return Ok(());
                }
                if !valid_managed_identity(roster, member, name)
                    || view.admitted.contains_key(member)
                    || private.peers.values().any(|existing| existing == verifier)
                    || view.member_count(roster) >= MANAGED_MEMBER_LIMIT
                {
                    return Err(Error(
                        409,
                        "Server identity is already registered or the directory is full.",
                    ));
                }
                let invitation = private
                    .invites
                    .get(invite)
                    .filter(|invitation| invitation.expires_at_ms > *now)
                    .ok_or(Error(401, "Server invitation is invalid or expired."))?;
                view.admitted.insert(
                    member.clone(),
                    ServerMember {
                        id: member.clone(),
                        name: name.clone(),
                        role: invitation.role,
                    },
                );
                private.peers.insert(member.clone(), verifier.clone());
                private.invites.remove(invite);
            }
            MembershipAction::Anchor { member, endpoint } => {
                if member == authority && view.anchor(roster, member) != endpoint.as_deref() {
                    return Err(Error(
                        409,
                        "Transfer directory authority before changing the current leader's anchor.",
                    ));
                }
                if member != &roster.coordinator_id && !view.contains(roster, member) {
                    return Err(Error(404, "Server member was not found."));
                }
                if let Some(endpoint) = endpoint {
                    if crate::access::registry::server_membership::normalize_anchor(endpoint)?
                        != *endpoint
                        || QuorumNode::from_roster(roster, member).is_none()
                    {
                        return Err(Error(
                            409,
                            "Register quorum keys before enabling an anchor.",
                        ));
                    }
                }
                view.anchors.insert(member.clone(), endpoint.clone());
            }
            MembershipAction::WorkspaceVoters {
                workspace,
                expected_revision,
                voters,
            } => {
                let current = view.voters_for(checkpoint, workspace).ok_or(Error(
                    409,
                    "An existing workspace voting configuration is required.",
                ))?;
                if current.server_ids == *voters {
                    return Ok(());
                }
                if current.revision != *expected_revision {
                    return Err(Error(
                        409,
                        "Workspace voting configuration changed. Review it before retrying.",
                    ));
                }
                if voters.is_empty()
                    || voters.windows(2).any(|pair| pair[0] >= pair[1])
                    || !voters.iter().all(|id| current.server_ids.contains(id))
                {
                    return Err(Error(
                        409,
                        "Only withdrawal of existing workspace voters is supported.",
                    ));
                }
                let revision = current
                    .revision
                    .checked_add(1)
                    .ok_or(Error(409, "Workspace voter revision exhausted."))?;
                view.workspace_voters.insert(
                    workspace.clone(),
                    WorkspaceVoters {
                        revision,
                        server_ids: voters.clone(),
                    },
                );
            }
            MembershipAction::NetworkVoters {
                expected_revision,
                voters,
            } => {
                let current = view
                    .network_voters(roster)
                    .ok_or(Error(409, "Directory voting is unavailable."))?;
                if current.revision != *expected_revision {
                    return Err(Error(
                        409,
                        "Directory voting configuration changed. Review it before retrying.",
                    ));
                }
                if let Some(pending) = &view.network_voter_change {
                    return if pending.server_ids == *voters {
                        Ok(())
                    } else {
                        Err(Error(
                            409,
                            "Another directory voting change is still pending.",
                        ))
                    };
                }
                if current.server_ids == *voters {
                    return Ok(());
                }
                let revision = current
                    .revision
                    .checked_add(1)
                    .ok_or(Error(409, "Directory voter revision exhausted."))?;
                let target = DirectoryVoters {
                    revision,
                    server_ids: voters.clone(),
                };
                if !view.valid_voter_target(roster, authority, &target) {
                    return Err(Error(
                        409,
                        "Keep the certified leader in the voting set and admit new voters as learners first.",
                    ));
                }
                view.network_voter_change = Some(target);
            }
            MembershipAction::Remove { member } => {
                if !view.can_remove_network_member(roster, member)
                    || view.anchor(roster, member).is_some()
                    || checkpoint.workspace_voters.keys().any(|workspace| {
                        view.voters_for(checkpoint, workspace)
                            .is_some_and(|voters| voters.server_ids.contains(member))
                    })
                {
                    return Err(Error(
                        409,
                        "Remove the server from the quorum or anchor configuration first.",
                    ));
                }
                if !view.contains(roster, member) {
                    return Ok(());
                }
                if view.admitted.remove(member).is_none() {
                    view.removed.insert(member.clone());
                }
                if !roster.members.iter().any(|entry| entry.id == *member) {
                    view.anchors.remove(member);
                }
                private.peers.remove(member);
                view.roles.remove(member);
            }
        }
        view.index = index;
        Ok(())
    }
}

#[derive(Default)]
pub(in crate::access) struct Writer {
    node: std::sync::Mutex<Option<DirectoryRaft>>,
    writes: tokio::sync::Mutex<()>,
}

pub(super) struct Attached<'a>(&'a Writer);

impl Drop for Attached<'_> {
    fn drop(&mut self) {
        if let Ok(mut node) = self.0.node.lock() {
            *node = None;
        }
    }
}

impl Writer {
    pub(super) fn attach(&self, raft: &DirectoryRaft) -> io::Result<Attached<'_>> {
        let mut node = self
            .node
            .lock()
            .map_err(|_| io::Error::other("Directory writer is unavailable"))?;
        if node.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "Directory writer is already attached",
            ));
        }
        *node = Some(raft.clone());
        Ok(Attached(self))
    }

    fn raft(&self) -> Option<DirectoryRaft> {
        self.node.lock().ok()?.clone()
    }
}

pub(in crate::access) fn writable(access: &Access) -> bool {
    let Some(publication) = access.directory_recovery.publication() else {
        return false;
    };
    publication.checkpoint.roster.directory_writes_sealed
        && access.directory_writer.raft().is_some_and(|raft| {
            let metrics = raft.metrics();
            let metrics = metrics.borrow_watched();
            metrics.state == ServerState::Leader
                && metrics.current_term == publication.readiness.term
                && metrics.id == publication.readiness.candidate
        })
}

pub(super) fn publication(
    access: &Access,
    checkpoint: DirectoryCheckpoint,
    readiness: RecoveryReadiness,
    certificate: RecoveryCertificate,
    roles: Option<DirectoryRoles>,
) -> Result<RecoveryPublication, Error> {
    let mut publication = RecoveryPublication {
        checkpoint,
        readiness,
        certificate,
        managed_roles: None,
    };
    if let Some(roles) = roles {
        publication.managed_roles = Some(
            access
                .registry
                .sign_managed_directory(&publication, roles)?,
        );
    }
    Ok(publication)
}

pub(in crate::access) async fn set_role(
    access: &Access,
    actor: &Session,
    member: String,
    role: ServerRole,
) -> Result<(), Error> {
    submit(access, Some(actor), MembershipAction::Role { member, role })
        .await
        .map(drop)
}

pub(in crate::access) async fn invite(
    access: &Access,
    actor: &Session,
    role: ServerRole,
) -> Result<Invitation, Error> {
    let now = now();
    let (result, digest, invitation) = new_managed_invite(role, now)?;
    submit(
        access,
        Some(actor),
        MembershipAction::Invite {
            digest,
            invitation,
            now,
        },
    )
    .await?;
    Ok(result)
}

pub(in crate::access) async fn join(
    access: &Access,
    request: ServerJoinRequest,
    token: &str,
) -> Result<RecoveryPublication, Error> {
    let (invite, verifier) = managed_join_digests(&request.code, &request.name, token)?;
    submit(
        access,
        None,
        MembershipAction::Join {
            member: request.server_id.to_ascii_lowercase(),
            name: request.name.trim().into(),
            invite,
            verifier,
            now: now(),
        },
    )
    .await
}

pub(in crate::access) async fn remove(
    access: &Access,
    actor: &Session,
    member: String,
) -> Result<(), Error> {
    submit(access, Some(actor), MembershipAction::Remove { member })
        .await
        .map(drop)
}

pub(in crate::access) async fn set_anchor(
    access: &Access,
    actor: &Session,
    member: String,
    endpoint: Option<&str>,
) -> Result<(), Error> {
    let endpoint = endpoint
        .map(crate::access::registry::server_membership::normalize_anchor)
        .transpose()?;
    submit(
        access,
        Some(actor),
        MembershipAction::Anchor { member, endpoint },
    )
    .await
    .map(drop)
}

pub(in crate::access) async fn set_workspace_voters(
    access: &Access,
    actor: &Session,
    workspace: String,
    mut request: SetWorkspaceVoters,
) -> Result<WorkspaceVoters, Error> {
    request.server_ids.sort_unstable();
    let result = submit(
        access,
        Some(actor),
        MembershipAction::WorkspaceVoters {
            workspace: workspace.clone(),
            expected_revision: request.expected_revision,
            voters: request.server_ids,
        },
    )
    .await?;
    result
        .managed_roles
        .and_then(|view| view.roles.workspace_voters.get(&workspace).cloned())
        .or_else(|| result.checkpoint.workspace_voters.get(&workspace).cloned())
        .ok_or(Error(503, "Workspace voter change is unavailable."))
}

pub(in crate::access) async fn set_network_voters(
    access: &Access,
    actor: &Session,
    mut request: SetDirectoryVoters,
) -> Result<DirectoryVoters, Error> {
    request.server_ids.sort_unstable();
    let result = submit(
        access,
        Some(actor),
        MembershipAction::NetworkVoters {
            expected_revision: request.expected_revision,
            voters: request.server_ids,
        },
    )
    .await?;
    let roster = &result.checkpoint.roster;
    result
        .managed_roles
        .and_then(|view| {
            view.roles
                .network_voter_change
                .clone()
                .or_else(|| view.roles.network_voters(roster).cloned())
        })
        .or_else(|| {
            roster
                .directory_voter_history
                .last()
                .map(|commit| commit.voters.clone())
        })
        .or_else(|| roster.directory_voters.clone())
        .ok_or(Error(503, "Directory voter change is unavailable."))
}

pub(in crate::access) async fn recovery_peer(
    access: &Access,
    token: &str,
    publication: &RecoveryPublication,
) -> Result<bool, Error> {
    let unavailable = || Error(503, "Certified directory leader is unavailable.");
    let raft = access.directory_writer.raft().ok_or_else(unavailable)?;
    let metrics = raft.metrics().borrow_watched().clone();
    if metrics.state != ServerState::Leader
        || metrics.current_term != publication.readiness.term
        || metrics.id != publication.readiness.candidate
    {
        return Err(unavailable());
    }
    let state = raft
        .with_state_machine(|machine| Box::pin(machine.applied()))
        .await
        .map_err(|_| unavailable())?;
    let DirectoryState::Prepared {
        certificate: Some(certificate),
        managed_roles,
        managed_credentials,
        ..
    } = state
    else {
        return Err(unavailable());
    };
    if certificate != publication.certificate
        || managed_roles.as_ref() != publication.managed_roles.as_ref().map(|view| &view.roles)
    {
        return Err(unavailable());
    }
    let member = if let Some(member) = managed_credentials.member(token) {
        member.to_owned()
    } else {
        access
            .registry
            .authenticate_recovery_peer(token, Some(&publication.checkpoint))?
    };
    Ok(managed_roles
        .as_ref()
        .is_none_or(|view| view.contains(&publication.checkpoint.roster, &member)))
}

async fn submit(
    access: &Access,
    actor: Option<&Session>,
    action: MembershipAction,
) -> Result<RecoveryPublication, Error> {
    let unavailable = || Error(503, "Certified directory leader is unavailable.");
    let operation = async {
        let _write = access.directory_writer.writes.lock().await;
        if let Some(actor) = actor {
            access.registry.authorize_recovery_admin(actor, now())?;
        }
        let raft = access.directory_writer.raft().ok_or_else(unavailable)?;
        let metrics = raft.metrics().borrow_watched().clone();
        if metrics.state != ServerState::Leader {
            return Err(unavailable());
        }
        let (state, (applied, membership)) = raft
            .with_state_machine(|machine| {
                Box::pin(async move {
                    Ok::<_, io::Error>((machine.applied().await, machine.applied_state().await?))
                })
            })
            .await
            .map_err(|_| unavailable())?
            .map_err(|_| unavailable())?;
        let (
            DirectoryState::Prepared {
                checkpoint,
                recovery,
                certificate: Some(certificate),
                managed_roles,
                managed_credentials,
                ..
            },
            Some(applied),
        ) = (state, applied)
        else {
            return Err(unavailable());
        };
        let local = access.server_id();
        let roster = &checkpoint.roster;
        let voters = managed_roles
            .as_ref()
            .and_then(|view| view.network_voters(roster))
            .or_else(|| {
                roster
                    .directory_voter_history
                    .last()
                    .map(|commit| &commit.voters)
            })
            .or(roster.directory_voters.as_ref())
            .ok_or_else(unavailable)?;
        if !roster.directory_writes_sealed
            || recovery.candidate != local
            || recovery.term != metrics.current_term
            || metrics.membership_config != metrics.committed_membership_config
            || membership != *metrics.committed_membership_config
            || membership.get_joint_config().as_slice()
                != [voters.server_ids.iter().cloned().collect::<BTreeSet<_>>()]
            || access
                .registry
                .prepare_directory_recovery(
                    &checkpoint,
                    recovery.term,
                    &recovery.voter_authorizations,
                )?
                .as_ref()
                != Some(&recovery)
        {
            return Err(unavailable());
        }
        let index = applied.index().checked_add(1).ok_or_else(unavailable)?;
        let mut expected = managed_roles.unwrap_or_default();
        let mut credentials = managed_credentials;
        if let MembershipAction::Join { verifier, .. } = &action
            && access
                .registry
                .recovery_verifier_taken(&checkpoint, verifier)?
        {
            return Err(Error(409, "Server credential is already in use."));
        }
        let command = MembershipCommand {
            certificate_index: certificate.index,
            action,
        };
        command.apply(
            &checkpoint,
            &recovery.candidate,
            &mut expected,
            &mut credentials,
            index,
        )?;
        let payload = format!(
            "{MEMBERSHIP_PREFIX}{}",
            serde_json::to_string(&command).map_err(|_| unavailable())?
        );
        let mut results = raft
            .client_write_many([payload], WriteOption::expect_last_log_id(applied))
            .await
            .map_err(|_| unavailable())?;
        let outcome = results
            .next()
            .await
            .ok_or_else(unavailable)?
            .map_err(|_| unavailable())?
            .map_err(|_| {
                Error(
                    503,
                    "The directory quorum did not accept the requested log position.",
                )
            })?;
        let state = raft
            .with_state_machine(|machine| Box::pin(machine.applied()))
            .await
            .map_err(|_| unavailable())?;
        let DirectoryState::Prepared {
            managed_roles,
            managed_credentials,
            ..
        } = state
        else {
            return Err(Error(
                503,
                "The committed directory state did not match the submitted change.",
            ));
        };
        if outcome.log_id.index() != index
            || managed_roles.as_ref() != (expected.index > 0).then_some(&expected)
            || managed_credentials != credentials
        {
            return Err(unavailable());
        }
        let endpoint = roster
            .anchors
            .get(&local)
            .cloned()
            .ok_or_else(unavailable)?;
        let publication = publication(access, checkpoint, recovery, certificate, managed_roles)?;
        let upstream = access.registry.upstream().ok_or_else(unavailable)?;
        access.registry.accept_recovered_directory(
            &upstream.token,
            &local,
            &endpoint,
            publication.clone(),
        )?;
        Ok(publication)
    };
    tokio::time::timeout(Duration::from_secs(5), operation)
        .await
        .map_err(|_| unavailable())?
}
