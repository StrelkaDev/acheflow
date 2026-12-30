pub(super) mod media;
use super::remote_chat::broker::{Ledger, LedgerChange};
use super::*;
use crate::quorum::{
    GroupIdentity, LogStore, ReplicatedState, StateMachine,
    relay::{ElectionRelay, QuorumGroup, RelayNetworkFactory, VoteConfig},
};
use acheflow_media_api::{
    server_membership::{
        SetWorkspaceVoters, TransferWorkspaceLeadership, WorkspaceVoterReplacement, WorkspaceVoters,
    },
    server_workspace::{
        CatalogEntry, CatalogOperation, ProjectCatalog, ProjectExport, ProjectId,
        SavedExecutorRules, SharedExecutorRules,
    },
};
use futures_util::StreamExt;
use openraft::async_runtime::watch::WatchReceiver;
use openraft::entry::RaftEntry;
use openraft::raft::{ReadPolicy, WriteOption};
use openraft::storage::RaftStateMachine;
use openraft::type_config::alias::EntryOf;
use openraft::vote::RaftLeaderId;
use openraft::{
    ChangeMembers, Config, EntryPayload, Instant, Precondition, Raft, RaftMetrics, ServerState,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    sync::Mutex,
    time::Duration,
};
use tokio_util::sync::CancellationToken;

const MAX_ASSIGNMENTS: usize = 128;
const MAX_STANDBYS: usize = 8;
const RECENT_ACK: Duration = Duration::from_secs(3);
const POLL: Duration = Duration::from_millis(250);
type WorkspaceRaft = Raft<VoteConfig, StateMachine<VoteConfig, WorkspaceState>>;
type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Assignments {
    pub project_id: ProjectId,
    pub workspace_id: String,
    pub revision: u64,
    pub executors: BTreeMap<String, String>,
}

// A checkpoint is a replay boundary, never an authorization to run.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(super) struct RuleCheckpoint {
    pub owner: String,
    pub term: u64,
    pub generation: String,
    pub stream: [u8; 32],
    pub after: u64,
}

#[derive(Serialize, Deserialize)]
struct CheckpointUpdate {
    workspace_id: String,
    project_id: ProjectId,
    network_id: String,
    id: String,
    expected: Option<RuleCheckpoint>,
    next: RuleCheckpoint,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectExecution {
    #[serde(default)]
    media: BTreeMap<String, media::Record>,
    #[serde(default)]
    checkpoints: BTreeMap<String, RuleCheckpoint>,
    rules: SavedExecutorRules,
    assignments: Assignments,
    chat: Ledger,
}

impl ProjectExecution {
    fn new(workspace: &str, id: &ProjectId) -> Self {
        Self {
            media: BTreeMap::new(),
            checkpoints: BTreeMap::new(),
            rules: SavedExecutorRules {
                project_id: id.clone(),
                workspace_id: workspace.into(),
                revision: 0,
                rules: restricted(),
            },
            assignments: Assignments {
                workspace_id: workspace.into(),
                project_id: id.clone(),
                revision: 0,
                executors: BTreeMap::new(),
            },
            chat: Ledger::default(),
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkspaceState {
    workspace_id: String,
    catalog: BTreeMap<ProjectId, ProjectExport>,
    projects: BTreeMap<ProjectId, ProjectExecution>,
    voters: Vec<String>,
    #[serde(default = "initial_voters_revision")]
    voters_revision: u64,
    #[serde(default)]
    pending_voters: Option<WorkspaceVoters>,
    #[serde(default)]
    replacement: WorkspaceVoterReplacement,
}

#[derive(Serialize, Deserialize)]
struct ChatUpdate {
    project_id: ProjectId,
    workspace_id: String,
    network_id: String,
    term: u64,
    ledger_revision: u64,
    assignment_revision: u64,
    rules_revision: u64,
    changes: Vec<LedgerChange>,
}

#[derive(Serialize, Deserialize)]
#[serde(
    tag = "type",
    content = "data",
    rename_all = "snake_case",
    deny_unknown_fields
)]
enum Command {
    Media(media::Update),
    Save(ProjectExport),
    Rules(SavedExecutorRules),
    Assignments(Assignments),
    Chat(ChatUpdate),
    Checkpoint(Box<CheckpointUpdate>),
    Voters {
        workspace_id: String,
        expected_revision: u64,
        target: WorkspaceVoters,
    },
    ReplacementPolicy {
        workspace_id: String,
        policy: WorkspaceVoterReplacement,
    },
    ReplaceVoter {
        workspace_id: String,
        voters_revision: u64,
        policy_revision: u64,
        leader_term: u64,
        outgoing: String,
        standby: String,
    },
}

fn unavailable() -> Error {
    Error(503, "Workspace quorum leader is unavailable.")
}

fn conflict() -> Error {
    Error(
        409,
        "Workspace or quorum revision changed. Refresh before retrying.",
    )
}

fn initial_voters_revision() -> u64 {
    1
}

fn restricted() -> SharedExecutorRules {
    SharedExecutorRules::Restricted { grants: Vec::new() }
}

impl WorkspaceState {
    fn new(workspace: String, voters: Vec<String>) -> Self {
        Self {
            workspace_id: workspace,
            catalog: BTreeMap::new(),
            projects: BTreeMap::new(),
            voters,
            voters_revision: initial_voters_revision(),
            pending_voters: None,
            replacement: Default::default(),
        }
    }

    fn project_mut(&mut self, id: &ProjectId) -> &mut ProjectExecution {
        self.projects
            .entry(id.clone())
            .or_insert_with(|| ProjectExecution::new(&self.workspace_id, id))
    }

    fn into_project(mut self, id: &ProjectId) -> ProjectExecution {
        self.projects
            .remove(id)
            .unwrap_or_else(|| ProjectExecution::new(&self.workspace_id, id))
    }

    fn voters(&self) -> WorkspaceVoters {
        WorkspaceVoters {
            revision: self.voters_revision,
            server_ids: self.voters.clone(),
        }
    }

    fn replacement_target(&self, outgoing: &str, standby: &str) -> Option<WorkspaceVoters> {
        let revision = self.voters_revision.checked_add(1)?;
        let mut server_ids = self.voters.clone();
        let position = server_ids.iter().position(|id| id == outgoing)?;
        if server_ids.iter().any(|id| id == standby)
            || !self.replacement.standby_ids.iter().any(|id| id == standby)
        {
            return None;
        }
        server_ids[position] = standby.into();
        server_ids.sort_unstable();
        Some(WorkspaceVoters {
            revision,
            server_ids,
        })
    }

    fn validate(&self, command: &Command) -> Result<()> {
        if let Command::Save(edit) = command {
            let project = &edit.project;
            if project.name.len() > 128
                || project.id != self.workspace_id
                || project.version != 1
                || project.executor_rules.is_some()
            {
                return Err(Error(422, "Invalid project scope, version or policy."));
            }
            if self
                .catalog
                .get(&project.project_id)
                .map_or(0, |p| p.revision)
                != edit.revision
            {
                return Err(conflict());
            }
            if (self.catalog.len() >= 64 && edit.revision == 0)
                || serde_json::to_vec(command)
                    .map_err(|_| unavailable())?
                    .len()
                    > 24 * 1024
            {
                return Err(Error(
                    413,
                    "Workspace catalog or project exceeds the replication limit.",
                ));
            }
            return project_transfer::layout::validate(project)
                .map_err(|_| Error(422, "Invalid project layout."));
        }
        let initial;
        let scope = match command {
            Command::Media(u) => Some(&u.project_id),
            Command::Checkpoint(update) => Some(&update.project_id),
            Command::Chat(update) => Some(&update.project_id),
            Command::Rules(request) => Some(&request.project_id),
            Command::Assignments(request) => Some(&request.project_id),
            _ => None,
        };
        let project = match scope {
            Some(id) => match self.projects.get(id) {
                Some(project) => project,
                None => {
                    initial = ProjectExecution::new(&self.workspace_id, id);
                    &initial
                }
            },
            None => return self.validate_membership(command),
        };
        match command {
            Command::Media(u) => {
                if !self.projects.contains_key(&u.project_id) && self.projects.len() >= 64 {
                    return Err(conflict());
                }
                u.validate(project)
            }
            Command::Checkpoint(update) => {
                let current = project.checkpoints.get(&update.id);
                if update.workspace_id != self.workspace_id
                    || current != update.expected.as_ref()
                    || update.id.len() > 128
                    || (current.is_none() && project.checkpoints.len() >= MAX_ASSIGNMENTS)
                    || current.is_some_and(|prior| {
                        prior.term > update.next.term
                            || (prior.stream == update.next.stream
                                && prior.after > update.next.after)
                    })
                {
                    return Err(conflict());
                }
                Ok(())
            }
            Command::Chat(update) => {
                if update.workspace_id != self.workspace_id
                    || update.ledger_revision != project.chat.revision
                    || update.assignment_revision != project.assignments.revision
                    || update.rules_revision != project.rules.revision
                    || !project.chat.validates(&update.changes)
                {
                    return Err(conflict());
                }
                Ok(())
            }
            Command::Rules(request) => {
                if request.workspace_id != self.workspace_id
                    || request.revision != project.rules.revision
                {
                    return Err(conflict());
                }
                request
                    .rules
                    .validate()
                    .map_err(|_| Error(422, "Invalid workspace executor rules."))
            }
            Command::Assignments(request) => {
                if request.workspace_id != self.workspace_id
                    || request.revision != project.assignments.revision
                {
                    return Err(conflict());
                }
                if request.executors.len() > MAX_ASSIGNMENTS
                    || request.executors.iter().any(|(command, server)| {
                        !acheflow_extension_api::integration::valid_id(command, 128)
                            || (!self.voters.contains(server)
                                && project.assignments.executors.get(command) != Some(server))
                    })
                {
                    return Err(Error(
                        422,
                        "Assignments must name commands and voters of this workspace.",
                    ));
                }
                Ok(())
            }
            _ => unreachable!("membership checked separately"),
        }
    }

    fn validate_membership(&self, command: &Command) -> Result<()> {
        match command {
            Command::Media(_)
            | Command::Save(_)
            | Command::Checkpoint(_)
            | Command::Chat(_)
            | Command::Rules(_)
            | Command::Assignments(_) => Err(conflict()),
            Command::Voters {
                workspace_id,
                expected_revision,
                target,
            } => {
                if workspace_id != &self.workspace_id
                    || *expected_revision != self.voters_revision
                    || self.voters_revision.checked_add(1) != Some(target.revision)
                    || self
                        .pending_voters
                        .as_ref()
                        .is_some_and(|pending| pending != target)
                {
                    return Err(conflict());
                }
                if !registry::server_membership::valid_voter_ids(&target.server_ids) {
                    return Err(Error(422, "Invalid workspace voting members."));
                }
                Ok(())
            }
            Command::ReplacementPolicy {
                workspace_id,
                policy,
            } => {
                if workspace_id != &self.workspace_id
                    || policy.revision != self.replacement.revision
                {
                    return Err(conflict());
                }
                let mut ids = policy.standby_ids.clone();
                ids.sort_unstable();
                if !(10..=3600).contains(&policy.offline_after_secs)
                    || ids.len() > MAX_STANDBYS
                    || (!ids.is_empty() && !registry::server_membership::valid_voter_ids(&ids))
                    || ids.iter().any(|id| {
                        self.voters.contains(id)
                            || self
                                .pending_voters
                                .as_ref()
                                .is_some_and(|pending| pending.server_ids.contains(id))
                    })
                {
                    return Err(Error(
                        422,
                        "Invalid workspace standby servers or offline interval.",
                    ));
                }
                Ok(())
            }
            Command::ReplaceVoter {
                workspace_id,
                voters_revision,
                policy_revision,
                outgoing,
                standby,
                ..
            } => {
                if workspace_id != &self.workspace_id
                    || *voters_revision != self.voters_revision
                    || *policy_revision != self.replacement.revision
                    || self.pending_voters.is_some()
                    || self.replacement_target(outgoing, standby).is_none()
                {
                    return Err(conflict());
                }
                Ok(())
            }
        }
    }
}

impl ReplicatedState<VoteConfig> for WorkspaceState {
    fn apply(&mut self, entry: &EntryOf<VoteConfig>) {
        if let EntryPayload::Membership(membership) = &entry.payload
            && let Some(target) = self.pending_voters.as_ref()
            && membership.get_joint_config().as_slice()
                == [target.server_ids.iter().cloned().collect::<BTreeSet<_>>()]
            && let Some(target) = self.pending_voters.take()
        {
            self.voters_revision = target.revision;
            self.voters = target.server_ids;
            let reserved = self.replacement.standby_ids.len();
            self.replacement
                .standby_ids
                .retain(|id| !self.voters.contains(id));
            if self.replacement.standby_ids.len() != reserved {
                self.replacement.revision = entry.log_id().index();
            }
        }
        let EntryPayload::Normal(value) = &entry.payload else {
            return;
        };
        let Ok(command) = serde_json::from_str::<Command>(value) else {
            return;
        };
        let term = entry.log_id().committed_leader_id().term();
        if matches!(&command, Command::ReplaceVoter { leader_term, .. } if term != *leader_term)
            || matches!(&command, Command::Checkpoint(update) if term != update.next.term)
            || matches!(&command, Command::Chat(update) if term != update.term)
        {
            return;
        }
        if self.validate(&command).is_err() {
            return;
        }
        let revision = entry.log_id().index();
        match command {
            Command::Media(u) => {
                self.project_mut(&u.project_id).media.insert(
                    u.owner,
                    media::Record {
                        revision,
                        jobs: u.jobs,
                    },
                );
            }
            Command::Save(mut edit) => {
                edit.revision = revision;
                self.catalog.insert(edit.project.project_id.clone(), edit);
            }
            Command::Checkpoint(update) => {
                self.project_mut(&update.project_id)
                    .checkpoints
                    .insert(update.id, update.next);
            }
            Command::Chat(update) => self
                .project_mut(&update.project_id)
                .chat
                .apply(update.changes, revision),
            Command::Rules(mut request) => {
                let project = self.project_mut(&request.project_id);
                if project.rules.rules != request.rules {
                    request.revision = revision;
                    project.rules = request;
                }
            }
            Command::Assignments(mut request) => {
                let project = self.project_mut(&request.project_id);
                if project.assignments.executors != request.executors {
                    request.revision = revision;
                    project.assignments = request;
                }
            }
            Command::Voters { target, .. } if target.server_ids != self.voters => {
                self.pending_voters = Some(target);
            }
            Command::ReplacementPolicy { mut policy, .. }
                if self.replacement.standby_ids != policy.standby_ids
                    || self.replacement.offline_after_secs != policy.offline_after_secs =>
            {
                policy.revision = revision;
                self.replacement = policy;
            }
            Command::ReplaceVoter {
                outgoing, standby, ..
            } => {
                self.pending_voters = self.replacement_target(&outgoing, &standby);
            }
            _ => {}
        }
    }
}

#[derive(Default)]
pub(super) struct Authority {
    running: Mutex<Option<Running>>,
    writes: tokio::sync::Mutex<()>,
    transfer: Arc<tokio::sync::Mutex<()>>,
}

struct Running {
    group: QuorumGroup,
    raft: WorkspaceRaft,
    cached: BTreeMap<ProjectId, SavedExecutorRules>,
    voters: Option<WorkspaceVoters>,
}

impl Authority {
    pub(super) fn cached_rules(
        &self,
        group: &QuorumGroup,
        project: &ProjectId,
    ) -> SharedExecutorRules {
        self.running
            .lock()
            .unwrap()
            .as_ref()
            .filter(|running| &running.group == group)
            .and_then(|running| running.cached.get(project).map(|state| state.rules.clone()))
            .unwrap_or_else(restricted)
    }

    fn raft(&self, group: &QuorumGroup) -> Result<WorkspaceRaft> {
        self.running
            .lock()
            .unwrap()
            .as_ref()
            .filter(|running| &running.group == group)
            .map(|running| running.raft.clone())
            .ok_or_else(unavailable)
    }

    fn update(&self, group: &QuorumGroup, state: &WorkspaceState) {
        let mut running = self.running.lock().unwrap();
        if let Some(running) = running.as_mut().filter(|running| &running.group == group) {
            for (id, project) in &state.projects {
                if running
                    .cached
                    .get(id)
                    .is_none_or(|old| old.revision < project.rules.revision)
                {
                    running.cached.insert(id.clone(), project.rules.clone());
                }
            }
            if running
                .voters
                .as_ref()
                .is_none_or(|old| old.revision <= state.voters_revision)
            {
                running.voters = Some(state.voters());
            }
        }
    }
}

fn active_project(access: &Access, workspace: &str) -> Result<ProjectId> {
    access
        .host
        .runtime
        .workspace
        .read()
        .unwrap()
        .as_ref()
        .filter(|w| w.id == workspace)
        .map(|w| w.project_id.clone())
        .ok_or_else(conflict)
}

fn active_workspace(access: &Access) -> Option<String> {
    access
        .host
        .runtime
        .workspace
        .read()
        .unwrap()
        .as_ref()
        .map(|workspace| workspace.id.clone())
}

fn active_group(access: &Access) -> Option<QuorumGroup> {
    access.registry.workspace_group(&active_workspace(access)?)
}

pub(super) fn writable(access: &Access) -> Option<bool> {
    let group = active_group(access)?;
    Some(
        access
            .workspace_authority
            .raft(&group)
            .is_ok_and(|raft| raft.metrics().borrow_watched().state == ServerState::Leader),
    )
}

pub(super) fn running(access: &Access) -> bool {
    access.workspace_authority.running.lock().unwrap().is_some()
}

pub(super) fn current_voters(access: &Access) -> Option<(String, WorkspaceVoters)> {
    let group = active_group(access)?;
    let running = access.workspace_authority.running.lock().unwrap();
    let voters = running
        .as_ref()
        .filter(|running| running.group == group)?
        .voters
        .clone()?;
    Some((group.workspace_id?, voters))
}

fn group_for(access: &Access, workspace: &str) -> Result<QuorumGroup> {
    active_group(access)
        .filter(|group| group.workspace_id.as_deref() == Some(workspace))
        .ok_or_else(conflict)
}

async fn applied(raft: &WorkspaceRaft) -> Result<WorkspaceState> {
    raft.with_state_machine(|machine| Box::pin(machine.applied()))
        .await
        .map_err(|_| unavailable())
}

pub(super) async fn rules(access: &Access, workspace: &str) -> Result<SavedExecutorRules> {
    let group = group_for(access, workspace)?;
    let raft = access.workspace_authority.raft(&group)?;
    let id = active_project(access, workspace)?;
    let rules = applied(&raft).await?.into_project(&id).rules;
    if active_project(access, workspace)? != id
        || rules.workspace_id != workspace
        || group_for(access, workspace)? != group
    {
        return Err(conflict());
    }
    Ok(rules)
}

pub(super) async fn assignments(access: &Access, workspace: &str) -> Result<Assignments> {
    let group = group_for(access, workspace)?;
    let raft = access.workspace_authority.raft(&group)?;
    let id = active_project(access, workspace)?;
    let assignments = applied(&raft).await?.into_project(&id).assignments;
    if active_project(access, workspace)? != id
        || assignments.workspace_id != workspace
        || group_for(access, workspace)? != group
    {
        return Err(conflict());
    }
    Ok(assignments)
}

pub(super) fn chat_candidates(access: &Access, workspace: &str) -> Vec<String> {
    let Ok(group) = group_for(access, workspace) else {
        return Vec::new();
    };
    if let Some((id, voters)) = current_voters(access)
        && id == workspace
    {
        return voters.server_ids;
    }
    let mut candidates = access
        .registry
        .quorum_routing(&group)
        .map_or_else(|_| Vec::new(), |(_, voters)| voters.server_ids);
    // An observer can still have the bootstrap voter list after a replacement.
    if let Ok(peers) = access.registry.anchor_delivery_peers(
        workspace,
        &[acheflow_media_api::peer_messages::ANCHOR_CHAT_COMMANDS],
    ) {
        for peer in peers {
            if !candidates.contains(&peer) {
                candidates.push(peer);
            }
        }
    }
    candidates
}

pub(super) fn chat_leader_hint(access: &Access, workspace: &str) -> Option<String> {
    let group = group_for(access, workspace).ok()?;
    let raft = access.workspace_authority.raft(&group).ok()?;
    raft.metrics().borrow_watched().current_leader.clone()
}

pub(super) struct ChatDispatch {
    pub checkpoints: BTreeMap<String, RuleCheckpoint>,
    pub project_id: ProjectId,
    pub revision: u64,
    pub assigned_server: Option<String>,
    pub interaction_server: Option<String>,
    pub rules: SharedExecutorRules,
    pub scope: (String, u64),
    pub ledger: Ledger,
    rules_revision: u64,
}

pub(super) async fn chat_dispatch(access: &Access, workspace: &str) -> Result<ChatDispatch> {
    let group = group_for(access, workspace)?;
    let raft = access.workspace_authority.raft(&group)?;
    let id = active_project(access, workspace)?;
    let (state, term) = tokio::time::timeout(Duration::from_secs(2), async {
        let read = raft
            .ensure_linearizable(ReadPolicy::ReadIndex)
            .await
            .map_err(|_| unavailable())?;
        Ok::<_, Error>((applied(&raft).await?, read.committed_leader_id().term()))
    })
    .await
    .map_err(|_| unavailable())??;
    if active_project(access, workspace)? != id
        || state.workspace_id != workspace
        || group_for(access, workspace)? != group
    {
        return Err(conflict());
    }
    let state = state.into_project(&id);
    Ok(ChatDispatch {
        checkpoints: state.checkpoints,
        project_id: id,
        revision: state.assignments.revision,
        assigned_server: state.assignments.executors.get("chat.send").cloned(),
        interaction_server: state
            .assignments
            .executors
            .get("interaction.trigger")
            .cloned(),
        rules: state.rules.rules,
        scope: (group.network_id, term),
        ledger: state.chat,
        rules_revision: state.rules.revision,
    })
}

pub(super) async fn checkpoint(
    access: &Access,
    target: &acheflow_media_api::server_workspace::ProjectTarget,
    network_id: &str,
    id: &str,
    expected: Option<RuleCheckpoint>,
    next: RuleCheckpoint,
) -> Result<()> {
    let update = CheckpointUpdate {
        workspace_id: target.workspace_id.clone(),
        project_id: target.project_id.clone(),
        network_id: network_id.into(),
        id: id.into(),
        expected,
        next,
    };
    submit(
        access,
        &target.workspace_id,
        Command::Checkpoint(Box::new(update)),
    )
    .await?;
    Ok(())
}

pub(super) async fn commit_chat(
    access: &Access,
    workspace: &str,
    dispatch: &ChatDispatch,
    changes: Vec<LedgerChange>,
) -> Result<()> {
    if changes.is_empty() {
        return Ok(());
    }
    if group_for(access, workspace)?.network_id != dispatch.scope.0 {
        return Err(conflict());
    }
    submit(
        access,
        workspace,
        Command::Chat(ChatUpdate {
            project_id: dispatch.project_id.clone(),
            workspace_id: workspace.into(),
            network_id: dispatch.scope.0.clone(),
            term: dispatch.scope.1,
            ledger_revision: dispatch.ledger.revision,
            assignment_revision: dispatch.revision,
            rules_revision: dispatch.rules_revision,
            changes,
        }),
    )
    .await?;
    Ok(())
}

pub(super) async fn save_rules(
    access: &Access,
    request: SavedExecutorRules,
) -> Result<SavedExecutorRules> {
    let workspace = request.workspace_id.clone();
    let id = request.project_id.clone();
    Ok(submit(access, &workspace, Command::Rules(request))
        .await?
        .into_project(&id)
        .rules)
}

pub(super) async fn save_assignments(access: &Access, request: Assignments) -> Result<Assignments> {
    let workspace = request.workspace_id.clone();
    let id = request.project_id.clone();
    Ok(submit(access, &workspace, Command::Assignments(request))
        .await?
        .into_project(&id)
        .assignments)
}

pub(super) async fn replacement_policy(
    access: &Access,
    workspace: &str,
) -> Result<WorkspaceVoterReplacement> {
    let group = group_for(access, workspace)?;
    let raft = access.workspace_authority.raft(&group)?;
    let state = applied(&raft).await?;
    if group_for(access, workspace)? != group {
        return Err(conflict());
    }
    Ok(state.replacement)
}

pub(super) async fn save_replacement_policy(
    access: &Access,
    workspace: String,
    policy: WorkspaceVoterReplacement,
) -> Result<WorkspaceVoterReplacement> {
    let group = group_for(access, &workspace)?;
    let current = applied(&access.workspace_authority.raft(&group)?)
        .await?
        .replacement;
    let (roster, _) = access.registry.quorum_routing(&group)?;
    if policy.standby_ids.iter().any(|id| {
        !current.standby_ids.contains(id)
            && (group.active_learner(&roster, id).is_none()
                || !access
                    .registry
                    .remote_target_matches_workspace(id, &workspace))
    }) {
        return Err(Error(
            409,
            "Standby servers must be active in the workspace with registered quorum keys.",
        ));
    }
    let command = Command::ReplacementPolicy {
        workspace_id: workspace.clone(),
        policy,
    };
    Ok(submit(access, &workspace, command).await?.replacement)
}

pub(super) async fn set_voters(
    access: &Access,
    workspace_id: String,
    mut request: SetWorkspaceVoters,
) -> Result<WorkspaceVoters> {
    let group = group_for(access, &workspace_id)?;
    let raft = access.workspace_authority.raft(&group)?;
    if raft.metrics().borrow_watched().state != ServerState::Leader {
        return Err(unavailable());
    }
    let state = applied(&raft).await?;
    request.server_ids.sort_unstable();
    if state.voters == request.server_ids && state.pending_voters.is_none() {
        return Ok(state.voters());
    }
    let target = WorkspaceVoters {
        revision: request
            .expected_revision
            .checked_add(1)
            .ok_or_else(conflict)?,
        server_ids: request.server_ids,
    };
    let command = Command::Voters {
        workspace_id: workspace_id.clone(),
        expected_revision: request.expected_revision,
        target: target.clone(),
    };
    state.validate(&command)?;
    if !target.server_ids.contains(&access.server_id()) {
        return Err(Error(
            409,
            "Keep the serving leader in the target voting set.",
        ));
    }
    let (roster, _) = access.registry.quorum_routing(&group)?;
    if target.server_ids.iter().any(|id| {
        !state.voters.contains(id)
            && (group.active_learner(&roster, id).is_none()
                || !access
                    .registry
                    .remote_target_matches_workspace(id, &workspace_id))
    }) {
        return Err(Error(
            409,
            "New voting servers must be active in the workspace with registered quorum keys.",
        ));
    }
    submit(access, &workspace_id, command).await?;
    Ok(target)
}

pub(super) async fn transfer_leadership(
    access: &Arc<Access>,
    workspace: &str,
    request: TransferWorkspaceLeadership,
) -> Result<()> {
    let group = group_for(access, workspace)?;
    let transfer = access
        .workspace_authority
        .transfer
        .clone()
        .try_lock_owned()
        .map_err(|_| {
            Error(
                409,
                "A workspace leadership transfer is already in progress.",
            )
        })?;
    let access = access.clone();
    let workspace = workspace.to_owned();
    // A disconnected administrator must not release the transfer guard while
    // OpenRaft is still carrying out the handoff.
    tokio::spawn(async move {
        let _transfer = transfer;
        confirm_transfer(&access, &workspace, &group, request).await
    })
    .await
    .map_err(|_| unavailable())?
}

async fn confirm_transfer(
    access: &Access,
    workspace: &str,
    group: &QuorumGroup,
    request: TransferWorkspaceLeadership,
) -> Result<()> {
    let unconfirmed = || Error(503, "Workspace leadership transfer was not confirmed.");
    tokio::time::timeout(Duration::from_secs(10), async {
        let _write = access.workspace_authority.writes.lock().await;
        if &group_for(access, workspace)? != group {
            return Err(conflict());
        }
        let raft = access.workspace_authority.raft(group)?;
        let metrics = raft.metrics().borrow_watched().clone();
        if metrics.state != ServerState::Leader {
            return Err(unavailable());
        }
        let state = applied(&raft).await?;
        if state.voters_revision != request.expected_revision
            || state.pending_voters.is_some()
            || metrics.membership_config != metrics.committed_membership_config
        {
            return Err(conflict());
        }
        let target = request.server_id;
        if target == metrics.id || !state.voters.contains(&target) {
            return Err(Error(
                409,
                "Choose another voting member of this workspace.",
            ));
        }
        if !recently_seen(&metrics, &target) {
            return Err(Error(
                409,
                "The selected voter is not responding to the workspace leader.",
            ));
        }
        if !caught_up(&metrics, &target) {
            return Err(Error(
                409,
                "The selected voter has not caught up with the workspace leader.",
            ));
        }
        if &group_for(access, workspace)? != group {
            return Err(conflict());
        }
        raft.trigger()
            .transfer_leader(target.clone())
            .await
            .map_err(|_| unavailable())?;
        let settled = raft
            .wait(Some(Duration::from_secs(8)))
            .metrics(
                |next| {
                    next.current_term > metrics.current_term
                        && next.local_committed.as_ref().is_some_and(|log| {
                            log.committed_leader_id().term() == next.current_term
                                && next.current_leader.as_ref()
                                    == Some(log.committed_leader_id().node_id())
                        })
                },
                "a workspace leader commits an entry in a new term",
            )
            .await
            .map_err(|_| unconfirmed())?;
        if settled.current_leader.as_ref() != Some(&target) {
            return Err(unconfirmed());
        }
        if &group_for(access, workspace)? != group {
            return Err(conflict());
        }
        Ok(())
    })
    .await
    .map_err(|_| unconfirmed())?
}

async fn submit(access: &Access, workspace: &str, command: Command) -> Result<WorkspaceState> {
    tokio::time::timeout(Duration::from_secs(5), async {
        let _write = access.workspace_authority.writes.lock().await;
        let group = group_for(access, workspace)?;
        let raft = access.workspace_authority.raft(&group)?;
        let metrics = raft.metrics().borrow_watched().clone();
        if metrics.state != ServerState::Leader {
            return Err(unavailable());
        }
        if let Command::ReplaceVoter {
            leader_term,
            outgoing,
            ..
        } = &command
            && (*leader_term != metrics.current_term || outgoing == &metrics.id)
        {
            return Err(conflict());
        }
        let (state, (last_applied, _)) = raft
            .with_state_machine(|machine| {
                Box::pin(async move {
                    Ok::<_, io::Error>((machine.applied().await, machine.applied_state().await?))
                })
            })
            .await
            .map_err(|_| unavailable())?
            .map_err(|_| unavailable())?;
        if matches!(&command, Command::Checkpoint(update)
            if metrics.current_term != update.next.term || metrics.id != update.next.owner || update.network_id != group.network_id)
        {
            return Err(conflict());
        }
        if matches!(&command, Command::Chat(update)
            if metrics.current_term != update.term || update.network_id != group.network_id)
        {
            return Err(conflict());
        }
        let project = match &command {
            Command::Checkpoint(update) => Some(&update.project_id),
            Command::Chat(update) => Some(&update.project_id),
            Command::Rules(request) => Some(&request.project_id),
            Command::Assignments(request) => Some(&request.project_id),
            _ => None,
        };
        if let Some(id) = project
            && active_project(access, workspace)? != *id
        {
            return Err(conflict());
        }
        state.validate(&command)?;
        let payload = serde_json::to_string(&command).map_err(|_| unavailable())?;
        let mut results = raft
            .client_write_many(
                [payload],
                WriteOption::expect_last_log_id(last_applied.ok_or_else(unavailable)?),
            )
            .await
            .map_err(|_| unavailable())?;
        results
            .next()
            .await
            .ok_or_else(unavailable)?
            .map_err(|_| unavailable())?
            .map_err(|_| unavailable())?;
        if group_for(access, workspace)? != group {
            return Err(conflict());
        }
        let state = applied(&raft).await?;
        let applied = match &command {
            Command::Media(u)=>state.projects.get(&u.project_id).and_then(|p|p.media.get(&u.owner)).is_some_and(|r|r.revision>u.expected && r.jobs==u.jobs),
            Command::Save(edit) => state
                .catalog
                .get(&edit.project.project_id)
                .is_some_and(|p| p.revision > edit.revision),
            Command::Rules(request) => state
                .projects
                .get(&request.project_id)
                .is_some_and(|p| request.rules == p.rules.rules),
            Command::Assignments(request) => state
                .projects
                .get(&request.project_id)
                .is_some_and(|p| request.executors == p.assignments.executors),
            Command::Checkpoint(update) => state.projects.get(&update.project_id)
                .is_some_and(|p| p.checkpoints.get(&update.id) == Some(&update.next)),
            Command::Chat(update) => state.projects.get(&update.project_id).is_some_and(|p| {
                p.chat.revision > update.ledger_revision && p.chat.contains(&update.changes)
            }),
            Command::Voters { target, .. } => {
                state.pending_voters.as_ref() == Some(target)
                    || (target.revision == state.voters_revision
                        && target.server_ids == state.voters)
            }
            Command::ReplacementPolicy { policy, .. } => {
                policy.offline_after_secs == state.replacement.offline_after_secs
                    && policy.standby_ids == state.replacement.standby_ids
            }
            Command::ReplaceVoter {
                voters_revision,
                outgoing,
                standby,
                ..
            } => {
                (state.voters_revision == *voters_revision
                    && state.pending_voters.as_ref().is_some_and(|target| {
                        state.replacement_target(outgoing, standby).as_ref() == Some(target)
                    }))
                    || (voters_revision.checked_add(1) == Some(state.voters_revision)
                        && state.voters.contains(standby)
                        && !state.voters.contains(outgoing))
            }
        };
        if !applied {
            return Err(conflict());
        }
        access.workspace_authority.update(&group, &state);
        Ok(state)
    })
    .await
    .map_err(|_| unavailable())?
}

async fn open(
    access: Arc<Access>,
    group: &QuorumGroup,
) -> io::Result<(WorkspaceRaft, Arc<ElectionRelay<Access>>)> {
    let workspace = group
        .workspace_id
        .clone()
        .ok_or_else(|| io::Error::other("Missing workspace"))?;
    let (roster, bootstrap) = access
        .registry
        .quorum_routing(group)
        .map_err(|error| io::Error::other(error.1))?;
    let identity = GroupIdentity {
        network_id: group.network_id.clone(),
        workspace_id: Some(workspace.clone()),
        server_id: access.server_id(),
    };
    let scope =
        serde_json::to_string(&(&group.network_id, &workspace)).map_err(io::Error::other)?;
    let path = access
        .workspace_quorum_root
        .join(format!("{}.redb", registry::hash(&scope)));
    let relay = ElectionRelay::new(access, group.clone())?;
    let store = LogStore::open_workspace(
        &path,
        &identity,
        bootstrap.revision,
        relay.members().clone(),
    )
    .await?;
    let machine = store
        .state_machine(WorkspaceState::new(
            workspace,
            relay.members().keys().cloned().collect(),
        ))
        .await?;
    let election_timeout_min = if roster.anchors.contains_key(&identity.server_id) {
        3000
    } else {
        5000
    };
    let config = Arc::new(Config {
        heartbeat_interval: 900,
        election_timeout_min,
        election_timeout_max: election_timeout_min + 2000,
        ..Default::default()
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
        if let Some(group) = active_group(&access)
            && group.workspace_raft()
            && access
                .registry
                .quorum_routing(&group)
                .is_ok_and(|(roster, voters)| {
                    let local = access.server_id();
                    voters.server_ids.contains(&local)
                        || group.active_learner(&roster, &local).is_some()
                })
        {
            let result = run(&access, &group, &shutdown).await;
            if let Err(error) = result {
                let message = error.to_string();
                if previous_error.as_ref() != Some(&message) {
                    crate::desktop::log(format_args!("Workspace Raft stopped: {message}"));
                    previous_error = Some(message);
                }
            } else {
                previous_error = None;
            }
        }
        tokio::select! {
            _ = shutdown.cancelled() => break,
            _ = tokio::time::sleep(POLL) => {},
        }
    }
}

async fn run(
    access: &Arc<Access>,
    group: &QuorumGroup,
    shutdown: &CancellationToken,
) -> io::Result<()> {
    let (raft, relay) = open(access.clone(), group).await?;
    let result = serve(access, group, &raft, &relay, shutdown).await;
    result.and(raft.shutdown().await.map_err(io::Error::other))
}

async fn serve(
    access: &Arc<Access>,
    group: &QuorumGroup,
    raft: &WorkspaceRaft,
    relay: &ElectionRelay<Access>,
    stop: &CancellationToken,
) -> io::Result<()> {
    *access.workspace_authority.running.lock().unwrap() = Some(Running {
        group: group.clone(),
        raft: raft.clone(),
        cached: BTreeMap::new(),
        voters: None,
    });
    let track = async {
        let mut published = None;
        loop {
            if active_group(access).as_ref() != Some(group) {
                break Ok(());
            }
            let state = applied(raft)
                .await
                .map_err(|error| io::Error::other(error.1))?;
            access.workspace_authority.update(group, &state);
            let active = active_project(access, &state.workspace_id).ok().map(|id| {
                let revision = state.projects.get(&id).map_or(0, |p| p.rules.revision);
                (id, revision)
            });
            if active != published {
                published = active;
                access.host.snapshot(0, 0);
                access.host.providers.reconcile(&access.host).await;
            }
            tokio::time::sleep(POLL).await;
        }
    };
    let result = tokio::select! {
        _ = stop.cancelled() => Ok(()),
        result = relay.run(raft, stop) => result,
        result = track => result,
        result = reconcile_voters(access, group, raft) => result,
    };
    *access.workspace_authority.running.lock().unwrap() = None;
    result
}

fn last_ack(metrics: &RaftMetrics<VoteConfig>, id: &str) -> Option<Duration> {
    metrics
        .heartbeat
        .as_ref()?
        .get(id)?
        .as_ref()
        .map(|ack| ack.elapsed())
}

fn recently_seen(metrics: &RaftMetrics<VoteConfig>, id: &str) -> bool {
    last_ack(metrics, id).is_some_and(|age| age < RECENT_ACK)
}

fn caught_up(metrics: &RaftMetrics<VoteConfig>, id: &str) -> bool {
    metrics
        .replication
        .as_ref()
        .and_then(|replication| replication.get(id))
        .and_then(Option::as_ref)
        .is_some_and(|matched| Some(matched.index()) == metrics.last_log_index)
}

async fn maintain_standbys(
    access: &Access,
    group: &QuorumGroup,
    raft: &WorkspaceRaft,
    metrics: &RaftMetrics<VoteConfig>,
    state: &WorkspaceState,
    observed_for: Duration,
) {
    if state.replacement.standby_ids.is_empty()
        || state
            .voters
            .iter()
            .filter(|id| *id == &metrics.id || recently_seen(metrics, id))
            .count()
            < state.voters.len() / 2 + 1
    {
        return;
    }
    let offline_after = Duration::from_secs(state.replacement.offline_after_secs);
    let outgoing = state.voters.iter().find(|id| {
        *id != &metrics.id
            && last_ack(metrics, id).map_or(observed_for, |age| age.min(observed_for))
                >= offline_after
    });
    let standby = state.replacement.standby_ids.iter().find(|id| {
        !state.voters.contains(id) && recently_seen(metrics, id) && caught_up(metrics, id)
    });
    if let Some((outgoing, standby)) = outgoing.zip(standby) {
        let workspace_id = state.workspace_id.clone();
        // This ordinary entry must commit under the current electorate before
        // the membership worker can submit a joint or final configuration.
        let _ = submit(
            access,
            &workspace_id,
            Command::ReplaceVoter {
                workspace_id: workspace_id.clone(),
                voters_revision: state.voters_revision,
                policy_revision: state.replacement.revision,
                leader_term: metrics.current_term,
                outgoing: outgoing.clone(),
                standby: standby.clone(),
            },
        )
        .await;
    } else if let Some(id) = state
        .replacement
        .standby_ids
        .iter()
        .find(|id| metrics.committed_membership_config.get_node(id).is_none())
    {
        admit_learner(access, group, raft, id).await;
    }
}

async fn admit_learner(access: &Access, group: &QuorumGroup, raft: &WorkspaceRaft, id: &str) {
    if let Ok((roster, _)) = access.registry.quorum_routing(group)
        && let Some(node) = group.active_learner(&roster, id)
    {
        let _ = raft.add_learner(id.to_owned(), node, false).await;
    }
}

async fn reconcile_voters(
    access: &Access,
    group: &QuorumGroup,
    raft: &WorkspaceRaft,
) -> io::Result<()> {
    let mut term = None;
    let mut observed = tokio::time::Instant::now();
    let mut ticks = tokio::time::interval(Duration::from_secs(1));
    loop {
        ticks.tick().await;
        let metrics = raft.metrics().borrow_watched().clone();
        if metrics.state != ServerState::Leader || !metrics.vote.is_committed() {
            term = None;
            continue;
        }
        if term != Some(metrics.current_term) {
            term = Some(metrics.current_term);
            observed = tokio::time::Instant::now();
        }
        if metrics.membership_config != metrics.committed_membership_config {
            continue;
        }
        let state = applied(raft)
            .await
            .map_err(|error| io::Error::other(error.1))?;
        let Some(target) = state.pending_voters else {
            maintain_standbys(access, group, raft, &metrics, &state, observed.elapsed()).await;
            continue;
        };
        let membership = metrics.committed_membership_config.membership();
        let wanted = target.server_ids.into_iter().collect::<BTreeSet<_>>();
        let current = state.voters.into_iter().collect::<BTreeSet<_>>();
        let config = membership.get_joint_config().as_slice();
        if config != [current.clone()] && config != [current.clone(), wanted.clone()] {
            continue;
        }
        if let Some(id) = wanted.iter().find(|id| membership.get_node(id).is_none()) {
            admit_learner(access, group, raft, id).await;
            continue;
        }
        let Some(last) = metrics
            .local_committed
            .as_ref()
            .filter(|log| Some(log.index()) == metrics.last_log_index)
        else {
            continue;
        };
        if !wanted
            .iter()
            .all(|id| current.contains(id) || id == &metrics.id || caught_up(&metrics, id))
        {
            continue;
        }
        let _ = raft
            .change_membership_if(
                ChangeMembers::ReplaceAllVoters(wanted),
                true,
                [
                    Precondition::LastLogId {
                        last_log_id: Some(last.clone()),
                    },
                    Precondition::LastMembershipLogId {
                        last_membership_log_id: metrics.membership_config.log_id().clone(),
                    },
                    Precondition::CommittedLeaderId {
                        committed_leader_id: metrics.vote.leader_id().to_committed(),
                    },
                ],
            )
            .await;
    }
}

pub(super) async fn catalog(
    access: &Access,
    workspace: &str,
    operation: CatalogOperation,
) -> Result<ProjectCatalog> {
    let group = group_for(access, workspace)?;
    let (state, selected) = match operation {
        CatalogOperation::Save {
            expected_revision,
            project,
        } => {
            let id = project.project_id.clone();
            let state = submit(
                access,
                workspace,
                Command::Save(ProjectExport {
                    revision: expected_revision,
                    project: *project,
                }),
            )
            .await?;
            (state, Some(id))
        }
        CatalogOperation::Publish { .. } => {
            return Err(Error(
                422,
                "Publish must be resolved at the originating host.",
            ));
        }
        read => {
            let raft = access.workspace_authority.raft(&group)?;
            tokio::time::timeout(
                Duration::from_secs(2),
                raft.ensure_linearizable(ReadPolicy::ReadIndex),
            )
            .await
            .map_err(|_| unavailable())?
            .map_err(|_| unavailable())?;
            let id = if let CatalogOperation::Open { project_id } = read {
                Some(project_id)
            } else {
                None
            };
            (applied(&raft).await?, id)
        }
    };
    if group_for(access, workspace)? != group || state.workspace_id != workspace {
        return Err(conflict());
    }
    let entries = state
        .catalog
        .values()
        .map(|p| CatalogEntry {
            project_id: p.project.project_id.clone(),
            name: p.project.name.clone(),
            revision: p.revision,
        })
        .collect();
    let revision = state
        .catalog
        .values()
        .map(|p| p.revision)
        .max()
        .unwrap_or_default();
    let selected = selected
        .map(|id| {
            state
                .catalog
                .get(&id)
                .cloned()
                .ok_or(Error(404, "Unknown project."))
        })
        .transpose()?;
    Ok(ProjectCatalog {
        preview: None,
        local_revision: 0,
        version: 1,
        workspace_id: workspace.into(),
        revision,
        entries,
        selected,
        bindings: vec![],
    })
}
