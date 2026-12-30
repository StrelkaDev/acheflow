pub(super) mod managed;
pub(super) mod recovery;
pub(super) mod voter_authorization;

use super::{
    Access,
    registry::server_membership::{
        directory_checkpoint::DirectoryCheckpoint,
        directory_recovery::{
            DirectoryRoles, ManagedCredentials, RecoveryCertificate, RecoveryReadiness,
            VoterAuthorization,
        },
        directory_voters::CommitReceipt,
    },
    server_membership,
};
use crate::quorum::{
    GroupIdentity, LogStore, ReplicatedState, StateMachine,
    relay::{ElectionRelay, QuorumGroup, RelayNetworkFactory, VoteConfig},
};
use acheflow_media_api::server_membership::DirectoryVoterCommit;
use futures_util::StreamExt;
use openraft::async_runtime::watch::WatchReceiver;
use openraft::entry::RaftEntry;
use openraft::raft::WriteOption;
use openraft::storage::RaftStateMachine;
use openraft::type_config::alias::EntryOf;
use openraft::vote::RaftLeaderId;
use openraft::{ChangeMembers, Config, EntryPayload, Precondition, Raft, ServerState};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, io, sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

const CHECKPOINT_PREFIX: &str = "acheflow-directory-checkpoint-v1:";
const RECOVERY_PREFIX: &str = "acheflow-directory-recovery-readiness-v1:";
const VOTER_AUTHORIZATION_PREFIX: &str = "acheflow-directory-voter-authorization-v1:";
const CERTIFICATE_PREFIX: &str = "acheflow-directory-recovery-certificate-v1:";

#[derive(Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub(super) enum DirectoryState {
    Prepared {
        checkpoint: Box<DirectoryCheckpoint>,
        recovery: RecoveryReadiness,
        #[serde(default)]
        recovery_index: Option<u64>,
        #[serde(default)]
        certificate: Option<RecoveryCertificate>,
        #[serde(default)]
        managed_roles: Option<DirectoryRoles>,
        #[serde(default)]
        managed_credentials: ManagedCredentials,
    },
    Checkpoint(Option<DirectoryCheckpoint>),
}

impl Default for DirectoryState {
    fn default() -> Self {
        Self::Checkpoint(None)
    }
}

impl ReplicatedState<VoteConfig> for DirectoryState {
    fn apply(&mut self, entry: &EntryOf<VoteConfig>) {
        match &entry.payload {
            EntryPayload::Membership(membership) => {
                if let Self::Prepared {
                    checkpoint,
                    recovery_index,
                    certificate,
                    managed_roles,
                    managed_credentials,
                    ..
                } = self
                {
                    if checkpoint.roster.directory_writes_sealed
                        && let Some(view) = managed_roles.as_mut()
                        && (certificate.is_some() || view.pending_authorized())
                    {
                        let config = membership.get_joint_config().as_slice();
                        let is_final = view.network_voter_change.as_ref().is_some_and(|target| {
                            config == [target.server_ids.iter().cloned().collect::<BTreeSet<_>>()]
                        });
                        if is_final && let Some(voters) = view.network_voter_change.take() {
                            view.index = entry.log_id().index();
                            view.network_voter_history.push(DirectoryVoterCommit {
                                voters,
                                log_index: view.index,
                            });
                            if certificate.is_none() {
                                *recovery_index = None;
                            }
                            return;
                        }
                        // A joint change or learner-only update keeps the existing delegation.
                        if view.network_voter_change.is_some()
                            || view
                                .network_voters(&checkpoint.roster)
                                .is_some_and(|current| {
                                    config
                                        == [current
                                            .server_ids
                                            .iter()
                                            .cloned()
                                            .collect::<BTreeSet<_>>()]
                                })
                        {
                            return;
                        }
                    }
                    if managed_roles.is_some() || !managed_credentials.invites.is_empty() {
                        *certificate = None;
                        *recovery_index = None;
                    } else {
                        *self = Self::Checkpoint(Some(*checkpoint.clone()));
                    }
                }
            }
            EntryPayload::Normal(value) => {
                if let Some(encoded) = value.strip_prefix(CHECKPOINT_PREFIX)
                    && let Ok(next) = serde_json::from_str::<DirectoryCheckpoint>(encoded)
                    && next.authentic()
                    && self.accepts(&next)
                {
                    *self = Self::Checkpoint(Some(next));
                } else if let Some(encoded) = value.strip_prefix(RECOVERY_PREFIX)
                    && let Ok(recovery) = serde_json::from_str::<RecoveryReadiness>(encoded)
                    && let Some(checkpoint) = self.checkpoint()
                    && entry.log_id().committed_leader_id().node_id() == &recovery.candidate
                    && entry.log_id().committed_leader_id().term() == recovery.term
                    && recovery.verifies(checkpoint)
                    && recovery.voter_authorizations.as_slice() == self.committed_authorizations()
                    && self.managed_roles().is_none_or(|view| {
                        view.network_voters(&checkpoint.roster) == recovery.voters(checkpoint)
                            && view
                                .anchor(&checkpoint.roster, &recovery.candidate)
                                .is_some()
                    })
                {
                    *self = Self::Prepared {
                        checkpoint: Box::new(checkpoint.clone()),
                        recovery,
                        recovery_index: Some(entry.log_id().index()),
                        certificate: None,
                        managed_roles: self.managed_roles().cloned(),
                        managed_credentials: match self {
                            Self::Prepared {
                                managed_credentials,
                                ..
                            } => managed_credentials.clone(),
                            Self::Checkpoint(_) => ManagedCredentials::default(),
                        },
                    };
                } else if let Some(encoded) = value.strip_prefix(CERTIFICATE_PREFIX)
                    && let Ok(next) = serde_json::from_str::<RecoveryCertificate>(encoded)
                    && let Self::Prepared {
                        checkpoint,
                        recovery,
                        recovery_index: Some(index),
                        certificate,
                        ..
                    } = self
                    && certificate.is_none()
                    && *index == next.index
                    && entry.log_id().committed_leader_id().node_id() == &recovery.candidate
                    && entry.log_id().committed_leader_id().term() == recovery.term
                    && next.verifies(checkpoint, recovery)
                {
                    *certificate = Some(next);
                } else if let Some(encoded) = value.strip_prefix(VOTER_AUTHORIZATION_PREFIX)
                    && let Ok(next) = serde_json::from_str::<VoterAuthorization>(encoded)
                    && let Self::Prepared {
                        checkpoint,
                        managed_roles: Some(view),
                        ..
                    } = self
                    && let Some((previous, target)) = view.next_voter_authorization(checkpoint)
                    && &next.target == target
                    && next.verifies(checkpoint, previous)
                {
                    view.index = entry.log_id().index();
                    view.voter_authorizations.push(next);
                } else if let Some(command) = value
                    .strip_prefix(managed::ROLE_PREFIX)
                    .and_then(|encoded| serde_json::from_str::<managed::RoleCommand>(encoded).ok())
                    && let Self::Prepared {
                        checkpoint,
                        recovery,
                        certificate: Some(certificate),
                        managed_roles,
                        ..
                    } = self
                    && checkpoint.roster.directory_writes_sealed
                    && certificate.index == command.certificate_index
                    && entry.log_id().committed_leader_id().node_id() == &recovery.candidate
                    && entry.log_id().committed_leader_id().term() == recovery.term
                    && checkpoint
                        .roster
                        .members
                        .iter()
                        .any(|member| member.id == command.member)
                {
                    let roles = managed_roles.get_or_insert_with(Default::default);
                    roles.index = entry.log_id().index();
                    roles.roles.insert(command.member, command.role);
                } else if let Some(command) = value
                    .strip_prefix(managed::MEMBERSHIP_PREFIX)
                    .and_then(|encoded| {
                        serde_json::from_str::<managed::MembershipCommand>(encoded).ok()
                    })
                    && let Self::Prepared {
                        checkpoint,
                        recovery,
                        certificate: Some(certificate),
                        managed_roles,
                        managed_credentials,
                        ..
                    } = self
                    && checkpoint.roster.directory_writes_sealed
                    && certificate.index == command.certificate_index
                    && entry.log_id().committed_leader_id().node_id() == &recovery.candidate
                    && entry.log_id().committed_leader_id().term() == recovery.term
                {
                    let mut view = managed_roles.clone().unwrap_or_default();
                    let mut private = managed_credentials.clone();
                    if command
                        .apply(
                            checkpoint,
                            &recovery.candidate,
                            &mut view,
                            &mut private,
                            entry.log_id().index(),
                        )
                        .is_ok()
                    {
                        *managed_roles = (view.index > 0).then_some(view);
                        *managed_credentials = private;
                    }
                }
            }
            EntryPayload::Blank => {}
        }
    }
}

impl DirectoryState {
    fn committed_authorizations(&self) -> &[VoterAuthorization] {
        self.managed_roles()
            .map(DirectoryRoles::committed_authorizations)
            .unwrap_or_default()
    }

    pub(super) fn checkpoint(&self) -> Option<&DirectoryCheckpoint> {
        match self {
            Self::Prepared { checkpoint, .. } => Some(checkpoint),
            Self::Checkpoint(checkpoint) => checkpoint.as_ref(),
        }
    }

    pub(super) fn recovery(&self) -> Option<&RecoveryReadiness> {
        match self {
            Self::Prepared { recovery, .. } => Some(recovery),
            Self::Checkpoint(_) => None,
        }
    }

    fn managed_roles(&self) -> Option<&DirectoryRoles> {
        match self {
            Self::Prepared { managed_roles, .. } => managed_roles.as_ref(),
            Self::Checkpoint(_) => None,
        }
    }

    fn accepts(&self, next: &DirectoryCheckpoint) -> bool {
        self.managed_roles().is_none()
            && !matches!(self, Self::Prepared { managed_credentials, .. } if !managed_credentials.invites.is_empty())
            && self.checkpoint().is_none_or(|current| {
                current.roster.network_id() == next.roster.network_id()
                    && current.roster.directory_voters == next.roster.directory_voters
                    && (!current.roster.directory_writes_sealed
                        || next.roster.directory_writes_sealed)
                    && (current.roster.revision < next.roster.revision
                        || (current.roster == next.roster
                            && current.workspace_voters != next.workspace_voters))
                    && current.workspace_voters.iter().all(|(id, voters)| {
                        next.workspace_voters.get(id).is_some_and(|candidate| {
                            candidate == voters || candidate.revision > voters.revision
                        })
                    })
            })
    }
}

pub(super) type DirectoryRaft = Raft<VoteConfig, StateMachine<VoteConfig, DirectoryState>>;

async fn replicate_directory(
    access: &Access,
    group: &QuorumGroup,
    raft: &DirectoryRaft,
) -> io::Result<()> {
    let mut ticks = tokio::time::interval(Duration::from_secs(2));
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticks.tick().await;
        let metrics = raft.metrics().borrow_watched().clone();
        if metrics.state != ServerState::Leader {
            continue;
        }
        let (state, (applied, membership)) = raft
            .with_state_machine(|machine| {
                Box::pin(async move {
                    Ok::<_, io::Error>((machine.applied().await, machine.applied_state().await?))
                })
            })
            .await
            .map_err(io::Error::other)??;
        if let Some(candidate) = access
            .registry
            .directory_checkpoint(group)
            .map_err(|error| io::Error::other(error.1))?
            .filter(|candidate| state.accepts(candidate))
        {
            let encoded = serde_json::to_string(&candidate).map_err(io::Error::other)?;
            let payload = format!("{CHECKPOINT_PREFIX}{encoded}");
            // An isolated leader can have a write pending until a new term.
            // Keep the receiver and membership reconciliation running meanwhile.
            let _ = raft.client_write(payload).await;
            continue;
        }
        let (Some(checkpoint), Some(applied)) = (state.checkpoint(), applied) else {
            continue;
        };
        let Some(voters) = state
            .managed_roles()
            .and_then(|view| view.network_voters(&checkpoint.roster))
            .or_else(|| group.committed(&checkpoint.roster))
        else {
            continue;
        };
        if state.managed_roles().is_some_and(|view| {
            view.network_voter_history.len() != state.committed_authorizations().len()
        }) || membership != *metrics.committed_membership_config
            || metrics.membership_config != metrics.committed_membership_config
            || metrics
                .committed_membership_config
                .get_joint_config()
                .as_slice()
                != [voters.server_ids.iter().cloned().collect::<BTreeSet<_>>()]
            || (state
                .recovery()
                .is_some_and(|ready| ready.term == metrics.current_term)
                && matches!(
                    state,
                    DirectoryState::Prepared {
                        recovery_index: Some(_),
                        ..
                    }
                ))
        {
            continue;
        }
        if let Some(ready) = access
            .registry
            .prepare_directory_recovery(
                checkpoint,
                metrics.current_term,
                state.committed_authorizations(),
            )
            .map_err(|error| io::Error::other(error.1))?
        {
            let encoded = serde_json::to_string(&ready).map_err(io::Error::other)?;
            let payload = format!("{RECOVERY_PREFIX}{encoded}");
            // Invalidate this proposal if the log advances, including any
            // membership changes or checkpoint writes that raced the check.
            let mut replies = raft
                .client_write_many([payload], WriteOption::expect_last_log_id(applied))
                .await
                .map_err(io::Error::other)?;
            if replies.next().await.is_some() {
                let ready_committed = raft
                    .with_state_machine(|machine| Box::pin(machine.applied()))
                    .await
                    .map_err(io::Error::other)?
                    .recovery()
                    == Some(&ready);
                if ready_committed {
                    crate::desktop::log(format_args!(
                        "Directory Raft leader committed recovery readiness"
                    ));
                }
            }
        }
    }
}

pub(super) async fn open(
    access: Arc<Access>,
    group: QuorumGroup,
) -> io::Result<(DirectoryRaft, Arc<ElectionRelay<Access>>)> {
    let identity = GroupIdentity {
        network_id: group.network_id.clone(),
        workspace_id: None,
        server_id: access.server_id(),
    };
    let path = access
        .directory_quorum_root
        .join(format!("{}.redb", identity.network_id));
    let revision = group.voters_revision;
    let relay = ElectionRelay::new(access, group)?;
    let store =
        LogStore::open_directory(&path, &identity, revision, relay.members().clone()).await?;
    let machine = store.state_machine(DirectoryState::default()).await?;
    // OpenRaft also uses the heartbeat interval as the append RPC deadline.
    // A reply traverses two anchor polls, even when both voters are healthy.
    let config = Arc::new(Config {
        heartbeat_interval: 900,
        election_timeout_min: 3000,
        election_timeout_max: 5000,
        ..Config::default()
    });
    let raft = Raft::new(
        identity.server_id,
        config,
        RelayNetworkFactory(relay.clone()),
        store,
        machine,
    )
    .await
    .map_err(io::Error::other)?;
    Ok((raft, relay))
}

pub(super) async fn sync(access: Arc<Access>, shutdown: CancellationToken) {
    let mut previous_error = None;
    while !shutdown.is_cancelled() {
        let result = run(&access, &shutdown).await;
        if let Err(error) = result {
            let message = error.to_string();
            if previous_error.as_ref() != Some(&message) {
                crate::desktop::log(format_args!("Directory Raft stopped: {message}"));
                previous_error = Some(message);
            }
        } else {
            previous_error = None;
        }
        tokio::select! {
            _ = shutdown.cancelled() => return,
            _ = tokio::time::sleep(Duration::from_secs(5)) => {},
        }
    }
}

async fn run(access: &Arc<Access>, shutdown: &CancellationToken) -> io::Result<()> {
    let Some(group) = access
        .registry
        .prepare_directory_quorum()
        .map_err(|error| io::Error::other(error.1))?
    else {
        return Ok(());
    };
    let (raft, relay) = open(access.clone(), group.clone()).await?;
    let result = serve(access, &group, &raft, &relay, shutdown).await;
    let stopped = raft.shutdown().await.map_err(io::Error::other);
    result.and(stopped)
}

pub(super) async fn serve(
    access: &Access,
    group: &QuorumGroup,
    raft: &DirectoryRaft,
    relay: &ElectionRelay<Access>,
    shutdown: &CancellationToken,
) -> io::Result<()> {
    serve_with_reconciliation(
        access,
        group,
        raft,
        relay,
        shutdown,
        reconcile_membership(access, group, raft),
    )
    .await
}

pub(super) async fn serve_with_reconciliation(
    access: &Access,
    group: &QuorumGroup,
    raft: &DirectoryRaft,
    relay: &ElectionRelay<Access>,
    shutdown: &CancellationToken,
    reconcile: impl Future<Output = io::Result<()>>,
) -> io::Result<()> {
    let _writer = access.directory_writer.attach(raft)?;
    let result = tokio::select! {
        _ = shutdown.cancelled() => Ok(()),
        result = relay.run(raft, shutdown) => result,
        result = replicate_directory(access, group, raft) => result,
        result = recovery::sync(access, raft) => result,
        result = voter_authorization::sync(access, raft) => result,
        result = reconcile => result,
    };
    access.directory_recovery.clear();
    access.directory_recovery.voter_authorizations.clear();
    result
}

async fn reconcile_membership(
    access: &Access,
    group: &QuorumGroup,
    raft: &DirectoryRaft,
) -> io::Result<()> {
    let mut ticks = tokio::time::interval(Duration::from_secs(2));
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticks.tick().await;
        let Ok((roster, _)) = access.registry.quorum_routing(group) else {
            continue;
        };
        let target = group.target(&roster);
        let metrics = raft.metrics().borrow_watched().clone();
        if !roster.directory_writes_sealed
            && let Some(target) = target
            && let Some(log) = metrics.committed_membership_config.log_id()
            && target.server_ids.contains(&metrics.id)
            && metrics
                .committed_membership_config
                .get_joint_config()
                .as_slice()
                == [target.server_ids.iter().cloned().collect::<BTreeSet<_>>()]
            && log.index()
                > roster
                    .directory_voter_history
                    .last()
                    .map_or(0, |commit| commit.log_index)
            && let Some(key) = roster.quorum_keys.get(&metrics.id)
        {
            let receipt = CommitReceipt {
                network_id: group.network_id.clone(),
                revision: target.revision,
                log_index: log.index(),
            };
            let _ = server_membership::report_directory_commit(access, key, receipt).await;
        }
        if metrics.state != ServerState::Leader
            || metrics.membership_config != metrics.committed_membership_config
        {
            continue;
        }
        let known = metrics.membership_config.membership();
        let state = raft
            .with_state_machine(|machine| Box::pin(machine.applied()))
            .await
            .map_err(io::Error::other)?;
        let sealed = roster.directory_writes_sealed
            || state
                .checkpoint()
                .is_some_and(|checkpoint| checkpoint.roster.directory_writes_sealed);
        let transition = if sealed {
            // The authorized intent survives a leader change in the Raft state.
            // A successor can finish it before obtaining a certificate of its own.
            state
                .checkpoint()
                .zip(state.managed_roles())
                .and_then(|(checkpoint, view)| {
                    let current = view.network_voters(&checkpoint.roster)?;
                    let target = view
                        .network_voter_change
                        .as_ref()
                        .filter(|_| view.pending_authorized())?;
                    Some((current, target))
                })
        } else {
            group.committed(&roster).zip(target)
        };
        if let Some((current, target)) = transition {
            let target: BTreeSet<_> = target.server_ids.iter().cloned().collect();
            let config = known.get_joint_config().as_slice();
            // The log already contains the target. Leave its index intact for publication.
            if config == [target.clone()] {
                continue;
            }
            let current: BTreeSet<_> = current.server_ids.iter().cloned().collect();
            if config != [current.clone()] && config != [current, target.clone()] {
                continue;
            }
            let tail = metrics.last_log_index.unwrap_or(0);
            let ready = target.iter().all(|id| {
                known.get_node(id).is_some()
                    && (known.voter_ids().any(|voter| voter == *id)
                        || metrics
                            .replication
                            .as_ref()
                            .and_then(|replication| replication.get(id))
                            .and_then(Option::as_ref)
                            .is_some_and(|matched| matched.index() >= tail))
            });
            if ready && metrics.vote.is_committed() {
                let _ = raft
                    .change_membership_if(
                        ChangeMembers::ReplaceAllVoters(target),
                        true,
                        [
                            Precondition::LastMembershipLogId {
                                last_membership_log_id: metrics.membership_config.log_id().clone(),
                            },
                            Precondition::CommittedLeaderId {
                                committed_leader_id: metrics.vote.leader_id().to_committed(),
                            },
                        ],
                    )
                    .await;
                continue;
            }
        }
        if let Some((id, node)) = roster
            .directory_learners
            .keys()
            .filter(|id| known.get_node(id).is_none())
            .find_map(|id| group.active_learner(&roster, id).map(|node| (id, node)))
        {
            // OpenRaft commits the learner's admission with the existing majority.
            // Replication to this node continues after admission returns.
            let _ = raft.add_learner(id.clone(), node, false).await;
        }
    }
}
