use super::*;
use super::{ProjectId, storage_key};
use acheflow_media_api::{
    control::RemoteChatRoute, server_membership::ServerRoster,
    server_workspace::SharedExecutorRules,
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, sync::Arc};

const ADVERTISEMENT_MS: u64 = 4_000;
const ANCHORED_ADVERTISEMENT_MS: u64 = 12_000;
pub(super) const COMMAND_MS: u64 = 30_000;
pub(super) const RETENTION_MS: u64 = 600_000;
const MAX_JOBS: usize = 1024;
const HOUSEKEEPING_BATCH: usize = 12;
const MAX_DIRECTORY: usize = 512;

#[derive(Clone, Default)]
pub(super) struct Broker {
    workspace: String,
    project_id: ProjectId,
    epoch: String,
    ads: BTreeMap<String, Advertisement>,
    jobs: BTreeMap<(String, String), Arc<Job>>,
    raft_scope: Option<(String, u64)>,
}

#[derive(Clone, Copy)]
pub(super) struct DispatchPolicy<'a> {
    pub rules: &'a SharedExecutorRules,
    pub assigned_server: Option<&'a str>,
    pub interaction_server: Option<&'a str>,
    pub assignment_revision: Option<u64>,
}

impl DispatchPolicy<'_> {
    fn allows_server(&self, server: &str, interaction: bool) -> bool {
        let assignment = if interaction {
            self.interaction_server
        } else {
            self.assigned_server
        };
        assignment.is_none_or(|assigned| assigned == server)
    }

    fn allows_sender(&self, sender: &ChatSender) -> bool {
        let Some((provider, channel)) = sender.target.split_once(':') else {
            return false;
        };
        self.rules.grants().is_none_or(|grants| {
            grants.iter().any(|grant| {
                grant.provider == provider
                    && grant.channel_id == channel
                    && grant.account_id == sender.account_id
                    && grant.capabilities.contains(&Capability::ChatSend)
            })
        })
    }

    fn allows_interaction(&self, executor: &InteractionExecutor) -> bool {
        executor.connection.as_ref().is_none_or(|connection| {
            self.rules.grants().is_none_or(|grants| {
                grants.iter().any(|grant| {
                    grant.provider == connection.provider
                        && grant.account_id == connection.account_id
                        && grant.channel_id == connection.channel_id
                        && grant.capabilities.contains(&Capability::InteractionTrigger)
                })
            })
        })
    }

    fn allows_command(
        &self,
        ads: &BTreeMap<String, Advertisement>,
        command: &WorkspaceCommand,
    ) -> bool {
        match command {
            WorkspaceCommand::Chat(send) => {
                select(ads, send).is_some_and(|sender| self.allows_sender(sender))
            }
            WorkspaceCommand::Interaction(request) => command
                .route()
                .and_then(|route| ads.get(&route.server_id))
                .is_some_and(|ad| {
                    ad.interactions.iter().any(|executor| {
                        executor.target == request.executor
                            && executor.supports(&request.interaction_id)
                            && self.allows_interaction(executor)
                    })
                }),
        }
    }
}

#[derive(Clone)]
struct Advertisement {
    expires: u64,
    senders: Vec<ChatSender>,
    interactions: Vec<InteractionExecutor>,
}

#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Job {
    id: String,
    request_id: String,
    fingerprint: [u8; 32],
    route: RemoteChatRoute,
    expires: u64,
    purge: u64,
    #[serde(default)]
    interaction: bool,
    state: JobState,
}

#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
enum JobState {
    Pending(Box<WorkspaceCommand>),
    Queued,
    Taken,
    Accepted,
    Done(SendOutcome),
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(in crate::access) struct Ledger {
    pub revision: u64,
    jobs: BTreeMap<String, (String, Job)>,
}

impl std::fmt::Debug for Ledger {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Ledger")
            .field("revision", &self.revision)
            .field("records", &self.jobs.len())
            .finish()
    }
}

#[derive(Serialize, Deserialize)]
pub(in crate::access) struct LedgerChange {
    id: String,
    row: Option<(String, Job)>,
}

impl Ledger {
    pub(in crate::access) fn is_interaction(&self, delivery: &str) -> Option<bool> {
        self.jobs
            .values()
            .find(|(_, j)| delivery_key(&j.request_id) == Some(delivery))
            .map(|(_, j)| j.interaction)
    }
    pub(super) fn source(&self, id: &str, send: &WorkspaceCommand, time: u64) -> Option<String> {
        let (source, job) = self.jobs.get(id)?;
        (job.id == work_id(source, send.request_id())
            && matches!(job.state, JobState::Taken)
            && job.expires > time
            && job.fingerprint == send_fingerprint(send))
        .then(|| source.clone())
    }
    pub(super) fn issued(&self, leader: &str, send: &WorkspaceCommand, time: u64) -> bool {
        self.jobs
            .get(&work_id(leader, send.request_id()))
            .is_some_and(|(source, job)| {
                source == leader
                    && matches!(job.state, JobState::Taken)
                    && job.expires > time
                    && job.fingerprint == send_fingerprint(send)
            })
    }

    // The issuing leader and transport timestamp can change on replay.
    // The replicated job remains the authority even after its local outbox is gone.
    pub(in crate::access) fn receipt(
        &self,
        delivery: &str,
        time: u64,
    ) -> Option<Option<SendOutcome>> {
        let (_, job) = self
            .jobs
            .values()
            .find(|(_, j)| delivery_key(&j.request_id) == Some(delivery))?;
        Some(match &job.state {
            JobState::Done(result) => Some(result.clone()),
            _ if time >= job.expires => Some(SendOutcome::Unknown {}),
            _ => None,
        })
    }

    pub fn validates(&self, changes: &[LedgerChange]) -> bool {
        let mut ids = BTreeSet::new();
        let mut size = self.jobs.len();
        !changes.is_empty()
            && changes.len() <= HOUSEKEEPING_BATCH * 2 + ANCHOR_BATCH * 3
            && changes.iter().all(|change| {
                if !ids.insert(&change.id) {
                    return false;
                }
                let occupied = self.jobs.contains_key(&change.id);
                match &change.row {
                    Some((source, job)) => {
                        size += usize::from(!occupied);
                        job.id == change.id
                            && job.id == work_id(source, &job.request_id)
                            && !matches!(job.state, JobState::Pending(_))
                    }
                    None => {
                        size -= usize::from(occupied);
                        occupied
                    }
                }
            })
            && size <= MAX_JOBS
    }

    pub fn apply(&mut self, changes: Vec<LedgerChange>, revision: u64) {
        for change in changes {
            if let Some(row) = change.row {
                self.jobs.insert(change.id, row);
            } else {
                self.jobs.remove(&change.id);
            }
        }
        self.revision = revision;
    }

    pub fn contains(&self, changes: &[LedgerChange]) -> bool {
        changes
            .iter()
            .all(|change| self.jobs.get(&change.id) == change.row.as_ref())
    }
}

impl Broker {
    pub(super) fn route_sender(
        &self,
        w: &str,
        project: &ProjectId,
        auth: &routing::Authorization,
    ) -> Option<ChatSender> {
        if self.workspace != w
            || self.project_id != *project
            || self.raft_scope.as_ref()?.1 != auth.term
        {
            return None;
        }
        let ad = self.ads.get(&auth.target.host_id)?;
        let provider = auth.target.instance_id.strip_prefix("provider.")?;
        ad.senders
            .iter()
            .find(|s| {
                ad.expires > now()
                    && s.server_owned
                    && s.sender.connection_id == auth.target.generation
                    && s.target
                        .split_once(':')
                        .is_some_and(|(id, _)| id == provider)
            })
            .cloned()
    }

    pub(super) fn issuer(
        &self,
        assigned: &AssignedSend,
        roster: &ServerRoster,
        policy: DispatchPolicy<'_>,
    ) -> Option<String> {
        if !policy.allows_command(&self.ads, &assigned.send) {
            return None;
        }
        self.jobs
            .iter()
            .find(|(_, job)| {
                job.id == assigned.id
                    && matches!(job.state, JobState::Taken)
                    && job.fingerprint == send_fingerprint(&assigned.send)
            })
            .map(|((source, _), _)| source.clone())
            .filter(|source| {
                source == &roster.coordinator_id || roster.members.iter().any(|m| m.id == *source)
            })
    }
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn restore_ledger(
        &mut self,
        workspace: &str,
        project: &ProjectId,
        scope: (String, u64),
        ledger: &Ledger,
    ) {
        if self.workspace != workspace
            || self.project_id != *project
            || self.raft_scope.as_ref() != Some(&scope)
        {
            *self = Self {
                workspace: workspace.into(),
                project_id: project.clone(),
                epoch: acheflow_media_api::workspace::new_token(),
                raft_scope: Some(scope),
                ..Self::default()
            };
        }
        self.jobs = ledger
            .jobs
            .values()
            .map(|(source, job)| {
                let key = (source.clone(), job.request_id.clone());
                let local = self.jobs.get(&key).filter(|local| {
                    matches!(job.state, JobState::Queued)
                        && matches!(local.state, JobState::Pending(_))
                        && local.fingerprint == job.fingerprint
                        && local.route == job.route
                });
                let job = local.cloned().unwrap_or_else(|| Arc::new(job.clone()));
                (key, job)
            })
            .collect();
    }

    pub fn ledger_changes(&self, ledger: &Ledger) -> Vec<LedgerChange> {
        let mut changes = Vec::new();
        for (id, (source, job)) in &ledger.jobs {
            if !self
                .jobs
                .contains_key(&(source.clone(), job.request_id.clone()))
            {
                changes.push(LedgerChange {
                    id: id.clone(),
                    row: None,
                });
            }
        }
        for ((source, _), job) in &self.jobs {
            let mut receipt = job.as_ref().clone();
            if matches!(receipt.state, JobState::Pending(_)) {
                receipt.state = JobState::Queued;
            }
            if ledger
                .jobs
                .get(&job.id)
                .is_none_or(|(previous, saved)| previous != source || saved != &receipt)
            {
                changes.push(LedgerChange {
                    id: job.id.clone(),
                    row: Some((source.clone(), receipt)),
                });
            }
        }
        changes
    }

    pub fn exchange_durable(
        &mut self,
        store: &store::Store,
        actor: &str,
        roster: &ServerRoster,
        request: Exchange,
        policy: DispatchPolicy<'_>,
        now: u64,
    ) -> Result<ExchangePage, Error> {
        if self.workspace != request.workspace_id
            || self.project_id != request.project_id
            || self.epoch.is_empty()
            || self.raft_scope.is_some()
        {
            let rows: Vec<(String, Job)> = store.load(
                &storage_key(&request.workspace_id, &request.project_id),
                "broker",
            )?;
            if rows.len() > MAX_JOBS {
                return Err(store::unavailable());
            }
            let mut loaded = Self {
                project_id: request.project_id.clone(),
                workspace: request.workspace_id.clone(),
                epoch: acheflow_media_api::workspace::new_token(),
                ..Self::default()
            };
            for (source, job) in rows {
                let key = (source, job.request_id.clone());
                if job.id != work_id(&key.0, &key.1)
                    || loaded.jobs.insert(key, Arc::new(job)).is_some()
                {
                    return Err(store::unavailable());
                }
            }
            let before = loaded.jobs.clone();
            for job in loaded.jobs.values_mut() {
                let recovered = match job.state {
                    JobState::Pending(_) | JobState::Queued => SendOutcome::Rejected {},
                    JobState::Taken | JobState::Accepted => SendOutcome::Unknown {},
                    JobState::Done(_) => continue,
                };
                Arc::make_mut(job).state = JobState::Done(recovered);
            }
            if loaded.jobs != before {
                loaded.save(store)?;
            }
            *self = loaded;
        }
        let before = self.jobs.clone();
        let page = self.exchange(actor, roster, request, policy, now);
        if self.jobs != before
            && let Err(error) = self.save(store)
        {
            self.jobs = before;
            return Err(error);
        }
        Ok(page)
    }

    fn save(&self, store: &store::Store) -> Result<(), Error> {
        let rows: Vec<_> = self
            .jobs
            .iter()
            .map(|((source, _), job)| (source, job.as_ref()))
            .collect();
        store.save(
            &storage_key(&self.workspace, &self.project_id),
            "broker",
            &rows,
        )
    }

    pub fn exchange(
        &mut self,
        actor: &str,
        roster: &ServerRoster,
        request: Exchange,
        policy: DispatchPolicy<'_>,
        now: u64,
    ) -> ExchangePage {
        if self.workspace != request.workspace_id
            || self.project_id != request.project_id
            || self.epoch.is_empty()
        {
            *self = Self {
                project_id: request.project_id.clone(),
                workspace: request.workspace_id,
                epoch: acheflow_media_api::workspace::new_token(),
                ..Self::default()
            };
        }
        let member = |id: &str| {
            id == roster.coordinator_id || roster.members.iter().any(|entry| entry.id == id)
        };
        let replicated = policy.assignment_revision.is_some();
        let housekeeping = if replicated {
            HOUSEKEEPING_BATCH
        } else {
            MAX_JOBS
        };
        self.ads.retain(|id, ad| ad.expires > now && member(id));
        let mut purged = 0;
        self.jobs.retain(|_, job| {
            if purged < housekeeping && job.purge <= now {
                purged += 1;
                return false;
            }
            true
        });

        // Reports from a worker can only finish work previously issued to that node.
        for report in request.reports {
            if report.replicated != replicated
                || (!replicated && report.coordinator_id != roster.coordinator_id)
            {
                continue;
            }
            if let Some(job) = self.jobs.values_mut().find(|job| {
                job.id == report.id
                    && matches!(
                        job.state,
                        JobState::Taken
                            | JobState::Accepted
                            | JobState::Done(SendOutcome::Unknown {})
                    )
                    && job.route.server_id == actor
                    && job.route.coordinator_id == report.coordinator_id
                    && job.route.node_epoch == report.node_epoch
            }) {
                if let Some(outcome) = report.outcome {
                    Arc::make_mut(job).state = JobState::Done(outcome);
                } else if matches!(job.state, JobState::Taken) {
                    Arc::make_mut(job).state = JobState::Accepted;
                }
            }
        }

        let name = roster
            .members
            .iter()
            .find(|entry| entry.id == actor)
            .map(|entry| entry.name.clone());
        let route = RemoteChatRoute {
            server_id: actor.to_owned(),
            coordinator_id: roster.coordinator_id.clone(),
            coordinator_epoch: self.epoch.clone(),
            node_epoch: request.node_epoch,
        };
        let senders = request
            .senders
            .into_iter()
            .map(|mut sender| {
                sender.server_name = name.clone();
                sender.sender.route = Some(route.clone());
                sender
            })
            .collect();
        let interactions = request
            .interaction_executors
            .into_iter()
            .map(|mut executor| {
                executor.target.route = Some(route.clone());
                executor.server_name = name.clone();
                executor
            })
            .collect();
        self.ads.insert(
            actor.into(),
            Advertisement {
                expires: now.saturating_add(if policy.assignment_revision.is_some() {
                    ANCHORED_ADVERTISEMENT_MS
                } else {
                    ADVERTISEMENT_MS
                }),
                senders,
                interactions,
            },
        );

        let mut transitioned = 0;
        for ((source, _), job) in &mut self.jobs {
            if transitioned == housekeeping {
                break;
            }
            let outcome = match job.state {
                JobState::Pending(_)
                    if job.expires <= now
                        || !member(source)
                        || !member(&job.route.server_id)
                        || !policy.allows_server(&job.route.server_id, job.interaction) =>
                {
                    SendOutcome::Rejected {}
                }
                JobState::Queued => SendOutcome::Rejected {},
                JobState::Taken | JobState::Accepted if job.expires <= now => {
                    SendOutcome::Unknown {}
                }
                _ => continue,
            };
            Arc::make_mut(job).state = JobState::Done(outcome);
            transitioned += 1;
        }

        let mut results = Vec::new();
        for send in request.outgoing {
            let key = (actor.to_owned(), send.request_id().to_owned());
            let existing = self.jobs.get(&key).or_else(|| {
                // Rule identity survives a change of leader and publisher reconnect.
                if !routed(send.request_id()) {
                    return None;
                }
                self.jobs
                    .values()
                    .find(|j| delivery_key(&j.request_id) == delivery_key(send.request_id()))
            });
            let request_id = send.request_id().to_owned();
            let interaction = matches!(&send, WorkspaceCommand::Interaction(_));
            let expires = send
                .request_id()
                .split_once(':')
                .and_then(|(time, _)| time.parse::<u64>().ok())
                .filter(|time| {
                    *time <= now.saturating_add(10_000) && now.saturating_sub(*time) < COMMAND_MS
                })
                .map(|time| time.min(now).saturating_add(COMMAND_MS));
            let fingerprint = send_fingerprint(&send);
            let outcome = if let Some(job) = existing {
                if job.fingerprint != fingerprint {
                    Some(SendOutcome::Unknown {})
                } else if let JobState::Done(outcome) = &job.state {
                    Some(outcome.clone())
                } else if matches!(job.state, JobState::Queued) {
                    Some(SendOutcome::Rejected {})
                } else {
                    None
                }
            } else if let Some(route) = send.route()
                && route.coordinator_id == roster.coordinator_id
                && route.coordinator_epoch == self.epoch
            {
                if let Some(expires) = expires
                    && (!routed(&request_id) || replicated && actor == roster.coordinator_id)
                    && self.jobs.len() < MAX_JOBS
                    && policy.allows_server(&route.server_id, interaction)
                    && policy.allows_command(&self.ads, &send)
                {
                    self.jobs.insert(
                        key,
                        Arc::new(Job {
                            id: work_id(actor, &request_id),
                            request_id: request_id.clone(),
                            fingerprint,
                            route: route.clone(),
                            expires,
                            purge: now.saturating_add(RETENTION_MS),
                            interaction,
                            state: JobState::Pending(Box::new(send)),
                        }),
                    );
                    None
                } else {
                    Some(SendOutcome::Rejected {})
                }
            } else {
                Some(SendOutcome::Unknown {})
            };
            if let Some(outcome) = outcome {
                results.push(SendResult {
                    request_id,
                    outcome,
                });
            }
        }
        let mut take = Vec::new();
        let batch = if policy.assignment_revision.is_some() {
            ANCHOR_BATCH
        } else {
            BATCH
        };
        for ((source, _), job) in &mut self.jobs {
            if take.len() == batch {
                break;
            }
            if job.route.server_id == actor
                && let JobState::Pending(send) = &job.state
            {
                if job.expires > now
                    && member(source)
                    && member(&job.route.server_id)
                    && policy.allows_server(&job.route.server_id, job.interaction)
                    && policy.allows_command(&self.ads, send)
                {
                    take.push(AssignedSend {
                        subject: None,
                        workspace_id: self.workspace.clone(),
                        project_id: self.project_id.clone(),
                        assignment_revision: policy.assignment_revision,
                        id: job.id.clone(),
                        send: send.as_ref().clone(),
                        expires_at_ms: job.expires,
                    });
                    // Persist the handoff before returning it, and discard the queued plaintext.
                    Arc::make_mut(job).state = JobState::Taken;
                } else {
                    Arc::make_mut(job).state = JobState::Done(SendOutcome::Rejected {});
                    if replicated {
                        break;
                    }
                }
            }
        }
        if replicated {
            for request_id in request.lookup {
                let key = (actor.to_owned(), request_id.clone());
                if let Some(job) = self.jobs.get(&key) {
                    let outcome = match &job.state {
                        JobState::Done(outcome) => outcome.clone(),
                        JobState::Queued => SendOutcome::Rejected {},
                        JobState::Taken | JobState::Accepted if job.expires <= now => {
                            SendOutcome::Unknown {}
                        }
                        _ => continue,
                    };
                    results.push(SendResult {
                        request_id,
                        outcome,
                    });
                }
            }
        }
        let senders = self
            .ads
            .iter()
            .filter(|(id, _)| id.as_str() != actor && policy.allows_server(id, false))
            .flat_map(|(_, ad)| ad.senders.iter())
            .filter(|sender| policy.allows_sender(sender))
            .take(MAX_DIRECTORY)
            .cloned()
            .collect();
        ExchangePage {
            challenges: vec![],
            workspace_id: self.workspace.clone(),
            project_id: self.project_id.clone(),
            senders,
            interaction_executors: self
                .ads
                .iter()
                .filter(|(id, _)| policy.allows_server(id, true))
                .flat_map(|(_, ad)| ad.interactions.iter())
                .filter(|executor| policy.allows_interaction(executor))
                .take(MAX_INTERACTION_EXECUTORS)
                .cloned()
                .collect(),
            take,
            results,
        }
    }
}

fn select<'a>(
    ads: &'a BTreeMap<String, Advertisement>,
    send: &SendRequest,
) -> Option<&'a ChatSender> {
    ads.get(&send.sender.route.as_ref()?.server_id)?
        .senders
        .iter()
        .find(|sender| sender.target == send.target && sender.sender == send.sender)
}

pub(super) fn send_fingerprint(send: &WorkspaceCommand) -> [u8; 32] {
    let bytes = serde_json::to_vec(send).expect("chat command is serializable");
    openssl::sha::sha256(&bytes)
}

pub(super) fn work_id(source: &str, request_id: &str) -> String {
    // They are serialized as a pair, so an attacker cannot move the delimiter.
    let bytes =
        serde_json::to_vec(&(source, request_id)).expect("command identity is serializable");
    openssl::sha::sha256(&bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use acheflow_media_api::{
        control::ChatSenderRef,
        server_membership::{ServerMember, ServerRole},
    };

    fn request(
        senders: Vec<ChatSender>,
        outgoing: Vec<SendRequest>,
        reports: Vec<Report>,
    ) -> Exchange {
        Exchange {
            confirmations: vec![],
            version: VERSION,
            workspace_id: "project".into(),
            project_id: "a".repeat(64).try_into().unwrap(),
            node_epoch: "fixture-node-epoch".into(),
            senders,
            outgoing: outgoing.into_iter().map(Into::into).collect(),
            interaction_executors: Vec::new(),
            reports,
            lookup: Vec::new(),
        }
    }

    fn worker() -> ChatSender {
        ChatSender {
            target: "fixture:channel".into(),
            channel_label: None,
            server_name: None,
            account_id: "account".into(),
            server_owned: true,
            sender: ChatSenderRef {
                client_id: "server-worker".into(),
                generation: 1,
                connection_id: "connection".into(),
                route: None,
            },
        }
    }

    fn roster() -> ServerRoster {
        ServerRoster {
            quorum_keys: Default::default(),
            quorum_agreement_keys: Default::default(),
            directory_voters: None,
            directory_quorum_active: false,
            directory_learners: Default::default(),
            directory_voter_change: None,
            directory_voter_history: Vec::new(),
            directory_credentials_digest: None,
            directory_writes_sealed: false,
            network_id: None,
            anchors: Default::default(),
            coordinator_id: "coordinator".into(),
            revision: 1,
            members: vec![ServerMember {
                id: "worker".into(),
                name: "Live".into(),
                role: ServerRole::Live,
            }],
        }
    }

    #[test]
    fn durable_handoff_is_saved_before_delivery_and_recovery_only_returns_outcomes() {
        let directory = crate::access::tests::Directory::new();
        let path = directory.path().with_extension("remote-chat");
        let store = store::Store::new(path.clone());
        let failed_path = directory.path().with_extension("not-a-directory");
        std::fs::write(&failed_path, "blocked").unwrap();
        let blocked = store::Store::new(failed_path);
        let roster = roster();
        let policy = DispatchPolicy {
            rules: &SharedExecutorRules::Local,
            assigned_server: None,
            interaction_server: None,
            assignment_revision: None,
        };
        let mut broker = Broker::default();
        broker
            .exchange_durable(
                &store,
                "worker",
                &roster,
                request(vec![worker()], vec![], vec![]),
                policy,
                1_000,
            )
            .unwrap();
        let available = broker
            .exchange_durable(
                &store,
                "coordinator",
                &roster,
                request(vec![], vec![], vec![]),
                policy,
                1_001,
            )
            .unwrap();
        let send = |suffix| SendRequest {
            request_id: format!("1001:{suffix}"),
            target: worker().target,
            sender: available.senders[0].sender.clone(),
            text: "persist this send".into(),
        };
        broker
            .exchange_durable(
                &store,
                "coordinator",
                &roster,
                request(
                    vec![],
                    vec![send("confirmed"), send("possibly-sent")],
                    vec![],
                ),
                policy,
                1_001,
            )
            .unwrap();
        assert!(
            broker
                .exchange_durable(
                    &blocked,
                    "worker",
                    &roster,
                    request(vec![worker()], vec![], vec![]),
                    policy,
                    1_002,
                )
                .is_err()
        );
        let taken = broker
            .exchange_durable(
                &store,
                "worker",
                &roster,
                request(vec![worker()], vec![], vec![]),
                policy,
                1_003,
            )
            .unwrap();
        assert_eq!(taken.take.len(), 2);
        let key = storage_key("project", &taken.project_id);
        let stored = std::fs::read_to_string(path.join(format!("{key}.broker.json"))).unwrap();
        let mut other = request(vec![], vec![], vec![]);
        other.project_id = ProjectId::new();
        other.lookup.push("1001:confirmed".into());
        let isolated = Broker::default()
            .exchange_durable(&store, "coordinator", &roster, other, policy, 1_003)
            .unwrap();
        assert!(
            isolated.take.is_empty() && isolated.senders.is_empty() && isolated.results.is_empty()
        );
        assert!(!stored.contains("persist this send"));
        let confirmed = taken
            .take
            .iter()
            .find(|job| job.send.request_id() == "1001:confirmed")
            .unwrap();
        broker
            .exchange_durable(
                &store,
                "worker",
                &roster,
                request(
                    vec![worker()],
                    vec![],
                    vec![Report {
                        id: confirmed.id.clone(),
                        coordinator_id: "coordinator".into(),
                        node_epoch: "fixture-node-epoch".into(),
                        outcome: Some(SendOutcome::Sent {
                            external_id: Some("platform-receipt".into()),
                        }),
                        replicated: false,
                    }],
                ),
                policy,
                1_004,
            )
            .unwrap();
        broker
            .exchange_durable(
                &store,
                "coordinator",
                &roster,
                request(vec![], vec![send("never-taken")], vec![]),
                policy,
                1_005,
            )
            .unwrap();

        let mut restarted = Broker::default();
        let destination = restarted
            .exchange_durable(
                &store,
                "worker",
                &roster,
                request(vec![worker()], vec![], vec![]),
                policy,
                1_006,
            )
            .unwrap();
        assert!(destination.take.is_empty());
        let recovered = restarted
            .exchange_durable(
                &store,
                "coordinator",
                &roster,
                request(
                    vec![],
                    vec![
                        send("confirmed"),
                        send("possibly-sent"),
                        send("never-taken"),
                    ],
                    vec![],
                ),
                policy,
                1_007,
            )
            .unwrap();
        assert_eq!(
            recovered
                .results
                .iter()
                .map(|result| result.outcome.clone())
                .collect::<Vec<_>>(),
            [
                SendOutcome::Sent {
                    external_id: Some("platform-receipt".into())
                },
                SendOutcome::Unknown {},
                SendOutcome::Rejected {},
            ]
        );
    }

    #[test]
    fn lost_reply_never_reissues_taken_work_and_restart_rejects_the_old_route() {
        let roster = roster();
        let policy = DispatchPolicy {
            rules: &SharedExecutorRules::Local,
            assigned_server: None,
            interaction_server: None,
            assignment_revision: None,
        };
        let mut broker = Broker::default();
        broker.exchange(
            "worker",
            &roster,
            request(vec![worker()], vec![], vec![]),
            policy,
            1_000,
        );
        let source_page = broker.exchange(
            "coordinator",
            &roster,
            request(vec![], vec![], vec![]),
            policy,
            1_001,
        );
        let send = SendRequest {
            request_id: "1001:one-send".into(),
            target: worker().target,
            sender: source_page.senders[0].sender.clone(),
            text: "hello".into(),
        };
        let mut foreign = send.clone();
        foreign.sender.route.as_mut().unwrap().coordinator_id = "other".into();
        let denied = broker.exchange(
            "coordinator",
            &roster,
            request(vec![], vec![foreign], vec![]),
            policy,
            1_001,
        );
        assert_eq!(denied.results[0].outcome, SendOutcome::Unknown {});
        for time in [1_001, 1_002] {
            assert!(
                broker
                    .exchange(
                        "coordinator",
                        &roster,
                        request(vec![], vec![send.clone()], vec![]),
                        policy,
                        time
                    )
                    .results
                    .is_empty()
            );
        }
        let taken = broker.exchange(
            "worker",
            &roster,
            request(vec![worker()], vec![], vec![]),
            policy,
            1_003,
        );
        assert_eq!(taken.take.len(), 1);
        assert!(
            broker
                .exchange(
                    "worker",
                    &roster,
                    request(vec![worker()], vec![], vec![]),
                    policy,
                    1_004
                )
                .take
                .is_empty()
        );
        let report = Report {
            id: taken.take[0].id.clone(),
            coordinator_id: "coordinator".into(),
            node_epoch: "fixture-node-epoch".into(),
            outcome: Some(SendOutcome::Sent {
                external_id: Some("fixture-message".into()),
            }),
            replicated: false,
        };
        assert!(
            broker
                .exchange(
                    "coordinator",
                    &roster,
                    request(vec![], vec![send.clone()], vec![report.clone()]),
                    policy,
                    1_005
                )
                .results
                .is_empty()
        );
        broker.exchange(
            "worker",
            &roster,
            request(vec![worker()], vec![], vec![report]),
            policy,
            1_006,
        );
        let received = broker.exchange(
            "coordinator",
            &roster,
            request(vec![], vec![send.clone()], vec![]),
            policy,
            1_007,
        );
        assert_eq!(
            received.results[0].outcome,
            SendOutcome::Sent {
                external_id: Some("fixture-message".into())
            }
        );

        broker.reset();
        broker.exchange(
            "worker",
            &roster,
            request(vec![worker()], vec![], vec![]),
            policy,
            1_008,
        );
        let retry = broker.exchange(
            "coordinator",
            &roster,
            request(vec![], vec![send], vec![]),
            policy,
            1_009,
        );
        assert_eq!(retry.results[0].outcome, SendOutcome::Unknown {});
        assert!(
            broker
                .exchange(
                    "worker",
                    &roster,
                    request(vec![worker()], vec![], vec![]),
                    policy,
                    1_010
                )
                .take
                .is_empty()
        );

        let fresh = broker.exchange(
            "coordinator",
            &roster,
            request(vec![], vec![], vec![]),
            policy,
            1_011,
        );
        let send = SendRequest {
            request_id: "1011:revoked".into(),
            target: worker().target,
            sender: fresh.senders[0].sender.clone(),
            text: "do not dispatch".into(),
        };
        assert!(
            broker
                .exchange(
                    "coordinator",
                    &roster,
                    request(vec![], vec![send.clone()], vec![]),
                    policy,
                    1_011
                )
                .results
                .is_empty()
        );
        let revoked = DispatchPolicy {
            rules: &SharedExecutorRules::Restricted { grants: vec![] },
            ..policy
        };
        assert!(
            broker
                .exchange(
                    "worker",
                    &roster,
                    request(vec![worker()], vec![], vec![]),
                    revoked,
                    1_012
                )
                .take
                .is_empty()
        );
        let rejected = broker.exchange(
            "coordinator",
            &roster,
            request(vec![], vec![send], vec![]),
            revoked,
            1_013,
        );
        assert_eq!(rejected.results[0].outcome, SendOutcome::Rejected {});

        let fresh = broker.exchange(
            "coordinator",
            &roster,
            request(vec![], vec![], vec![]),
            policy,
            1_014,
        );
        let send = SendRequest {
            request_id: "1014:worker-restart".into(),
            target: worker().target,
            sender: fresh.senders[0].sender.clone(),
            text: "do not target the new process".into(),
        };
        broker.exchange(
            "coordinator",
            &roster,
            request(vec![], vec![send.clone()], vec![]),
            policy,
            1_014,
        );
        let mut restarted = request(vec![worker()], vec![], vec![]);
        restarted.node_epoch = "worker-restarted".into();
        assert!(
            broker
                .exchange("worker", &roster, restarted, policy, 1_015)
                .take
                .is_empty()
        );
        let rejected = broker.exchange(
            "coordinator",
            &roster,
            request(vec![], vec![send], vec![]),
            policy,
            1_016,
        );
        assert_eq!(rejected.results[0].outcome, SendOutcome::Rejected {});
    }

    #[test]
    fn replicated_handoff_is_not_replayed_and_a_late_receipt_resolves_unknown() {
        let policy = DispatchPolicy {
            rules: &SharedExecutorRules::Local,
            assigned_server: Some("worker"),
            interaction_server: None,
            assignment_revision: Some(1),
        };
        let mut original = Broker::default();
        let mut ledger = Ledger::default();
        original.restore_ledger(
            "project",
            &"a".repeat(64).try_into().unwrap(),
            ("network".into(), 1),
            &ledger,
        );
        let roster = roster();
        original.exchange(
            "worker",
            &roster,
            request(vec![worker()], vec![], vec![]),
            policy,
            1_000,
        );
        let directory = original.exchange(
            "coordinator",
            &roster,
            request(vec![], vec![], vec![]),
            policy,
            1_000,
        );
        let send = SendRequest {
            request_id: format!("1000:route-{}", "f".repeat(64)),
            target: worker().target,
            sender: directory.senders[0].sender.clone(),
            text: "plaintext stays at the issuing server".into(),
        };
        original.exchange(
            "coordinator",
            &roster,
            request(vec![], vec![send.clone()], vec![]),
            policy,
            1_001,
        );
        let queued = original.ledger_changes(&ledger);
        assert!(ledger.validates(&queued));
        ledger.apply(queued, 1);
        let snapshot = serde_json::to_string(&ledger).unwrap();
        assert!(!snapshot.contains(&send.text));
        ledger = serde_json::from_str(&snapshot).unwrap();
        let handoff = original
            .exchange(
                "worker",
                &roster,
                request(vec![worker()], vec![], vec![]),
                policy,
                1_002,
            )
            .take
            .pop()
            .unwrap();
        let issued = original.ledger_changes(&ledger);
        ledger.apply(issued, 2);

        let mut successor = Broker::default();
        successor.restore_ledger(
            "project",
            &"a".repeat(64).try_into().unwrap(),
            ("network".into(), 2),
            &ledger,
        );
        let mut roster = roster;
        roster.coordinator_id = "successor".into();
        let report = Report {
            id: handoff.id,
            coordinator_id: "coordinator".into(),
            node_epoch: "fixture-node-epoch".into(),
            outcome: None,
            replicated: true,
        };
        let accepted = successor.exchange(
            "worker",
            &roster,
            request(vec![worker()], vec![], vec![report.clone()]),
            policy,
            1_003,
        );
        assert!(accepted.take.is_empty());
        let accepted = successor.ledger_changes(&ledger);
        ledger.apply(accepted, 3);
        assert!(matches!(
            ledger.jobs[&report.id].1.state,
            JobState::Accepted
        ));

        let delivery = "f".repeat(64);
        assert_eq!(ledger.receipt(&delivery, 1004), Some(None));
        let mut duplicate = send.clone();
        duplicate.request_id = format!("1004:route-{delivery}");
        let route = duplicate.sender.route.as_mut().unwrap();
        route.coordinator_id = "successor".into();
        route.coordinator_epoch = successor.epoch.clone();
        let replay = successor.exchange(
            "successor",
            &roster,
            request(vec![], vec![duplicate], vec![]),
            policy,
            1004,
        );
        assert_eq!(replay.results[0].outcome, SendOutcome::Unknown {});
        assert_eq!(successor.jobs.len(), 1);
        let lookup = || Exchange {
            lookup: vec![send.request_id.clone()],
            ..request(vec![], vec![], vec![])
        };
        let late = 1_000 + COMMAND_MS + 1;
        let unknown = successor.exchange("coordinator", &roster, lookup(), policy, late);
        assert_eq!(unknown.results[0].outcome, SendOutcome::Unknown {});
        let outcome = SendOutcome::Sent {
            external_id: Some("confirmed".into()),
        };
        let confirmed = Report {
            outcome: Some(outcome.clone()),
            ..report
        };
        successor.exchange(
            "worker",
            &roster,
            request(vec![], vec![], vec![confirmed]),
            policy,
            late + 1,
        );
        let found = successor.exchange("coordinator", &roster, lookup(), policy, late + 2);
        assert_eq!(found.results[0].outcome, outcome);
        assert!(
            successor
                .exchange("worker", &roster, lookup(), policy, late + 2)
                .results
                .is_empty()
        );
    }

    #[test]
    fn workspace_assignment_filters_senders_and_cancels_pending_chat() {
        let mut roster = roster();
        roster.members = ["first", "second"]
            .into_iter()
            .map(|id| ServerMember {
                id: id.into(),
                name: id.into(),
                role: ServerRole::Live,
            })
            .collect();
        let first = DispatchPolicy {
            rules: &SharedExecutorRules::Local,
            assigned_server: Some("first"),
            interaction_server: None,
            assignment_revision: Some(12),
        };
        let second = DispatchPolicy {
            assigned_server: Some("second"),
            ..first
        };
        let mut broker = Broker::default();
        for id in ["first", "second"] {
            broker.exchange(
                id,
                &roster,
                request(vec![worker()], vec![], vec![]),
                first,
                1_000,
            );
        }
        let page = broker.exchange(
            "coordinator",
            &roster,
            request(vec![], vec![], vec![]),
            first,
            1_001,
        );
        assert_eq!(page.senders.len(), 1);
        let sender = page.senders[0].sender.clone();
        assert_eq!(sender.route.as_ref().unwrap().server_id, "first");
        let pending = SendRequest {
            request_id: "1001:pending".into(),
            target: worker().target,
            sender,
            text: "hello".into(),
        };
        let page = broker.exchange(
            "coordinator",
            &roster,
            request(vec![], vec![pending.clone()], vec![]),
            first,
            1_001,
        );
        assert!(page.results.is_empty());
        let stale_sender = SendRequest {
            request_id: "1002:stale".into(),
            ..pending.clone()
        };
        let page = broker.exchange(
            "coordinator",
            &roster,
            request(vec![], vec![pending, stale_sender], vec![]),
            second,
            1_002,
        );
        assert_eq!(page.senders.len(), 1);
        assert_eq!(
            page.senders[0].sender.route.as_ref().unwrap().server_id,
            "second"
        );
        assert_eq!(page.results.len(), 2);
        assert!(
            page.results
                .iter()
                .all(|result| result.outcome == SendOutcome::Rejected {})
        );
        let page = broker.exchange(
            "first",
            &roster,
            request(vec![worker()], vec![], vec![]),
            first,
            1_003,
        );
        assert!(page.take.is_empty());
    }
}
